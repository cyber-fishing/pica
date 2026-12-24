//! Media store polling, decode dispatch, SVG rasterization, and worker result landing.

use std::sync::Arc;

use pica_media::MediaKind;
use rune::{Image, Pixels};

use crate::rich_islands::async_store::lock;

use super::detect::*;
use super::fetch::*;
use super::player::*;
use super::store::*;
use super::*;

impl MediaIslandStore {
    /// Advances fetched image bytes into Rune's bounded decoder, promotes completed
    /// decodes to [`MediaSlot::ImageReady`], and enforces [`MAX_DECODED_BYTES`] LRU eviction.
    /// Returns `true` when any visible state changed.
    ///
    /// Polls media slots, optionally deferring non-playing image decode commits while scrolling.
    /// Active playback ticks are rate-limited against `now` (~30 Hz) so bursty wakes never
    /// cause redundant commits, and this method NEVER calls `proxy_waker` synchronously
    /// (doing so from inside `poll()` creates a 0 ms self-wake busy loop that starves macOS
    /// AppKit event dispatch when a window is covered/occluded).
    pub(crate) fn poll_deferred(&self, scale: f32, now: f64, allow_commit: bool) -> bool {
        if !allow_commit && !self.has_active_player() {
            // Keep background fetch/decode pipeline moving off-thread while scrolling
            // so upcoming images are ready immediately when scroll settles, without
            // triggering mid-scroll UI commits.
            let _ = self.poll_at(scale, Some(now), false);
            return false;
        }
        self.poll_at(scale, Some(now), true)
    }

    pub(crate) fn poll(&self, scale: f32) -> bool {
        self.poll_at(scale, None, true)
    }

    pub(super) fn poll_at(&self, scale: f32, now: Option<f64>, allow_commit: bool) -> bool {
        const PLAYER_TICK_INTERVAL_SECS: f64 = 1.0 / 30.0 - 0.001;
        let mut changed = false;
        let mut any_playing = false;
        let mut finished_promotions: Vec<(MediaKey, EntryState)> = Vec::new();
        let mut cleared_upgrades: Vec<MediaKey> = Vec::new();
        let mut decode_candidates: Vec<(u64, MediaKey, bool)> = Vec::new();
        let mut svg_jobs: Vec<SvgRasterJob> = Vec::new();
        let mut fetch_jobs = Vec::new();
        let mut in_flight_decodes = 0_usize;
        {
            let mut inner = lock(&self.shared.inner);
            if allow_commit && std::mem::take(&mut inner.pending_commit) {
                changed = true;
            }
            let effective_budget = self
                .shared
                .budget
                .effective_limit(self.shared.max_decoded_bytes);
            let anim_cap = MAX_ANIMATED_IMAGE_DECODED_BYTES.min(effective_budget / 2);
            let mut static_retries: Vec<(MediaKey, Arc<[u8]>, f32, bool)> = Vec::new();
            for (key, entry) in &mut inner.slots {
                if allow_commit && std::mem::take(&mut entry.needs_commit) {
                    changed = true;
                }
                let entry_size_pt = entry.size_pt;
                match &mut entry.state {
                    EntryState::DecodingImage {
                        image,
                        source_bytes,
                        static_fallback,
                    } => {
                        if !image.is_ready() {
                            in_flight_decodes = in_flight_decodes.saturating_add(1);
                        } else if let Some(error) = image.error() {
                            if !*static_fallback && let Some(bytes) = source_bytes.take() {
                                static_retries.push((key.clone(), bytes, entry_size_pt, false));
                            } else {
                                finished_promotions.push((
                                    key.clone(),
                                    EntryState::Failed {
                                        message: format!("cannot decode image: {error}"),
                                        kind: Some(MediaKind::Image),
                                    },
                                ));
                            }
                        } else if let Some(size) = image.size() {
                            let cost = image.decoded_bytes();
                            if !*static_fallback
                                && image.is_animated()
                                && cost > anim_cap
                                && let Some(bytes) = source_bytes.take()
                            {
                                static_retries.push((key.clone(), bytes, entry_size_pt, false));
                            } else {
                                *source_bytes = None;
                                finished_promotions.push((
                                    key.clone(),
                                    EntryState::ImageReady {
                                        pixels: image.pixels().clone(),
                                        size,
                                        cost,
                                        static_fallback: *static_fallback,
                                        #[cfg(test)]
                                        frame_count: image.frame_count(),
                                    },
                                ));
                            }
                        }
                    }
                    EntryState::RasterizingSvg => {
                        in_flight_decodes = in_flight_decodes.saturating_add(1);
                    }
                    EntryState::RasterizedSvg { result } => {
                        if let Some(outcome) = result.take() {
                            match outcome {
                                Ok(raster) => {
                                    let cost = raster.byte_len();
                                    let size = raster.pixel_size;
                                    let pixels = Pixels::from_rgba(size[0], size[1], raster.rgba);
                                    finished_promotions.push((
                                        key.clone(),
                                        EntryState::ImageReady {
                                            pixels,
                                            size,
                                            cost,
                                            static_fallback: false,
                                            #[cfg(test)]
                                            frame_count: 1,
                                        },
                                    ));
                                }
                                Err(error) => {
                                    finished_promotions.push((
                                        key.clone(),
                                        EntryState::Failed {
                                            message: format!("cannot decode SVG: {error}"),
                                            kind: Some(MediaKind::Image),
                                        },
                                    ));
                                }
                            }
                        }
                    }
                    EntryState::FetchedImage { .. } => {
                        decode_candidates.push((entry.last_used, key.clone(), false));
                    }
                    EntryState::PlayerReady { player, observed } => {
                        let current = PlayerObservedState::capture(player);
                        if *observed != current {
                            *observed = current;
                            changed = true;
                        }
                        if player.is_playing() {
                            any_playing = true;
                        }
                    }
                    EntryState::Pending
                    | EntryState::ImageReady { .. }
                    | EntryState::Failed { .. } => {}
                }
                match &mut entry.upgrade {
                    Some(UpgradeState::DecodingImage {
                        image,
                        source_bytes,
                        static_fallback,
                    }) => {
                        if !image.is_ready() {
                            in_flight_decodes = in_flight_decodes.saturating_add(1);
                        } else if image.error().is_some() {
                            if !*static_fallback && let Some(bytes) = source_bytes.take() {
                                static_retries.push((key.clone(), bytes, entry_size_pt, true));
                            } else {
                                cleared_upgrades.push(key.clone());
                            }
                        } else if let Some(size) = image.size() {
                            let cost = image.decoded_bytes();
                            if !*static_fallback
                                && image.is_animated()
                                && cost > anim_cap
                                && let Some(bytes) = source_bytes.take()
                            {
                                static_retries.push((key.clone(), bytes, entry_size_pt, true));
                            } else {
                                *source_bytes = None;
                                finished_promotions.push((
                                    key.clone(),
                                    EntryState::ImageReady {
                                        pixels: image.pixels().clone(),
                                        size,
                                        cost,
                                        static_fallback: *static_fallback,
                                        #[cfg(test)]
                                        frame_count: image.frame_count(),
                                    },
                                ));
                                cleared_upgrades.push(key.clone());
                            }
                        }
                    }
                    Some(UpgradeState::RasterizingSvg) => {
                        in_flight_decodes = in_flight_decodes.saturating_add(1);
                    }
                    Some(UpgradeState::RasterizedSvg { result }) => {
                        if let Some(outcome) = result.take() {
                            if let Ok(raster) = outcome {
                                let cost = raster.byte_len();
                                let size = raster.pixel_size;
                                let pixels = Pixels::from_rgba(size[0], size[1], raster.rgba);
                                finished_promotions.push((
                                    key.clone(),
                                    EntryState::ImageReady {
                                        pixels,
                                        size,
                                        cost,
                                        static_fallback: false,
                                        #[cfg(test)]
                                        frame_count: 1,
                                    },
                                ));
                            }
                            cleared_upgrades.push(key.clone());
                        }
                    }
                    Some(UpgradeState::FetchedImage { .. }) => {
                        decode_candidates.push((entry.last_used, key.clone(), true));
                    }
                    Some(UpgradeState::Pending) | None => {}
                }
            }
            for (key, bytes, size_pt, is_upgrade) in static_retries {
                let image = self.shared.image_cache.load_scaled_with_limits(
                    bytes,
                    size_pt,
                    scale,
                    static_fallback_limits(),
                );
                if let Some(entry) = inner.slots.get_mut(&key) {
                    if is_upgrade {
                        entry.upgrade = Some(UpgradeState::DecodingImage {
                            image,
                            source_bytes: None,
                            static_fallback: true,
                        });
                    } else {
                        entry.state = EntryState::DecodingImage {
                            image,
                            source_bytes: None,
                            static_fallback: true,
                        };
                    }
                    in_flight_decodes = in_flight_decodes.saturating_add(1);
                    changed = true;
                }
            }
            if any_playing {
                match now {
                    Some(t) => {
                        if inner.last_player_tick == 0.0
                            || (t - inner.last_player_tick) >= PLAYER_TICK_INTERVAL_SECS
                        {
                            inner.last_player_tick = t;
                            changed = true;
                        }
                    }
                    None => {
                        changed = true;
                    }
                }
            } else {
                inner.last_player_tick = 0.0;
            }
            // Apply finished decode promotions first so newly freed decode slots and newly
            // decoded RGBA byte costs are both accounted for in this exact poll.
            for (key, state) in finished_promotions {
                if let EntryState::ImageReady { size, .. } = &state
                    && inner.dimensions.insert(key.clone(), *size) != Some(*size)
                {
                    inner.dimensions_epoch = inner.dimensions_epoch.saturating_add(1);
                }
                if let Some(entry) = inner.slots.get_mut(&key) {
                    entry.state = state;
                    if !allow_commit {
                        entry.needs_commit = true;
                    }
                }
                if allow_commit {
                    changed = true;
                }
            }
            for key in cleared_upgrades {
                if let Some(entry) = inner.slots.get_mut(&key) {
                    entry.upgrade = None;
                }
            }

            // Start decoding fetched images highest-priority (newest/top-of-doc) first,
            // strictly bounded by `MAX_IN_FLIGHT_DECODES` to prevent multi-hundred-MiB spikes.
            if in_flight_decodes < MAX_IN_FLIGHT_DECODES && !decode_candidates.is_empty() {
                decode_candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
                let mut started: Vec<(MediaKey, Image, Arc<[u8]>, bool)> = Vec::new();
                let mut started_svg: Vec<(MediaKey, bool)> = Vec::new();
                for (_, key, is_upgrade) in decode_candidates {
                    if in_flight_decodes >= MAX_IN_FLIGHT_DECODES {
                        break;
                    }
                    let Some(entry) = inner.slots.get(&key) else {
                        continue;
                    };
                    let (bytes, is_svg) = if is_upgrade {
                        let Some(UpgradeState::FetchedImage { bytes, is_svg }) = &entry.upgrade
                        else {
                            continue;
                        };
                        (bytes, *is_svg)
                    } else {
                        let EntryState::FetchedImage { bytes, is_svg } = &entry.state else {
                            continue;
                        };
                        (bytes, *is_svg)
                    };
                    if is_svg {
                        svg_jobs.push(SvgRasterJob {
                            key: key.clone(),
                            generation: entry.generation,
                            bytes: Arc::clone(bytes),
                            size_pt: entry.size_pt,
                            scale,
                            is_upgrade,
                            store: self.clone(),
                        });
                        started_svg.push((key, is_upgrade));
                    } else {
                        let source_bytes = Arc::clone(bytes);
                        let image = self.shared.image_cache.load_scaled_with_limits(
                            bytes.clone(),
                            entry.size_pt,
                            scale,
                            decode_limits(),
                        );
                        started.push((key, image, source_bytes, is_upgrade));
                    }
                    in_flight_decodes = in_flight_decodes.saturating_add(1);
                }
                for (key, image, source_bytes, is_upgrade) in started {
                    if let Some(entry) = inner.slots.get_mut(&key) {
                        if is_upgrade {
                            entry.upgrade = Some(UpgradeState::DecodingImage {
                                image,
                                source_bytes: Some(source_bytes),
                                static_fallback: false,
                            });
                        } else {
                            entry.state = EntryState::DecodingImage {
                                image,
                                source_bytes: Some(source_bytes),
                                static_fallback: false,
                            };
                        }
                    }
                    changed = true;
                }
                for (key, is_upgrade) in started_svg {
                    if let Some(entry) = inner.slots.get_mut(&key) {
                        if is_upgrade {
                            entry.upgrade = Some(UpgradeState::RasterizingSvg);
                        } else {
                            entry.state = EntryState::RasterizingSvg;
                        }
                    }
                    changed = true;
                }
            }

            // Compute total decoded RGBA bytes AFTER promotions so newly ready batches
            // can never escape the LRU budget and remain permanently resident in RAM.
            let budget = self
                .shared
                .budget
                .effective_limit(self.shared.max_decoded_bytes);
            let (evicted, remaining) = evict_ready_images_to_budget(&mut inner, budget);
            if evicted > 0 {
                changed = true;
            }
            drain_queued_fetches(&mut inner, &mut fetch_jobs);
            drop(inner);
            self.shared.budget.set_bytes(remaining);
        }
        for job in fetch_jobs {
            self.spawn(job);
        }
        for job in svg_jobs {
            self.spawn_svg_raster(job);
        }
        changed
    }

    /// Returns the current [`MediaSlot`] snapshot for `(document, destination)`.
    #[must_use]
    pub(crate) fn snapshot(&self, document: &str, destination: &str) -> Option<MediaSlot> {
        let key = MediaKey {
            document: document.to_owned(),
            destination: destination.to_owned(),
        };
        let mut inner = lock(&self.shared.inner);
        let bump = matches!(
            inner.slots.get(&key).map(|entry| &entry.state),
            Some(EntryState::ImageReady { .. })
        );
        if bump {
            inner.clock = inner.clock.saturating_add(1);
            let clock = inner.clock;
            if let Some(entry) = inner.slots.get_mut(&key) {
                entry.last_used = clock;
            }
        }
        let entry = inner.slots.get(&key)?;
        Some(match &entry.state {
            EntryState::Pending
            | EntryState::FetchedImage { .. }
            | EntryState::DecodingImage { .. }
            | EntryState::RasterizingSvg
            | EntryState::RasterizedSvg { .. } => MediaSlot::Pending {
                revision: entry.requested_at,
                known_size: inner.dimensions.get(&key).copied(),
            },
            EntryState::ImageReady {
                pixels,
                size,
                static_fallback,
                #[cfg(test)]
                frame_count,
                ..
            } => MediaSlot::ImageReady {
                pixels: pixels.clone(),
                size: *size,
                revision: entry.requested_at,
                static_fallback: *static_fallback,
                #[cfg(test)]
                frame_count: *frame_count,
            },
            EntryState::PlayerReady { player, .. } => MediaSlot::PlayerReady {
                player: player.clone(),
                revision: entry.requested_at,
            },
            EntryState::Failed { message, kind } => MediaSlot::Failed {
                message: message.clone(),
                kind: *kind,
                revision: entry.requested_at,
            },
        })
    }

    #[cfg(test)]
    pub(crate) fn total_decoded_bytes(&self) -> usize {
        lock(&self.shared.inner)
            .slots
            .values()
            .map(|entry| match &entry.state {
                EntryState::ImageReady { cost, .. } => *cost,
                _ => 0,
            })
            .sum()
    }

    /// Returns `true` when any embedded audio or video player is actively playing
    /// or loading its stream header so the host can schedule smooth clock/scrubber wakes.
    #[must_use]
    pub(crate) fn has_active_player(&self) -> bool {
        lock(&self.shared.inner).slots.values().any(|entry| {
            matches!(
                &entry.state,
                EntryState::PlayerReady { player, .. } if player.is_playing()
            )
        })
    }

    /// Returns `true` when a background worker or native player transitioned to a new
    /// visible state (`PlayerReady`, `Failed`, or header/error change) that has not yet
    /// been reported by `poll` / `poll_deferred`.
    #[must_use]
    pub(crate) fn has_deferred_ready(&self) -> bool {
        let inner = lock(&self.shared.inner);
        inner.pending_commit
            || inner.slots.values().any(|entry| {
                entry.needs_commit
                    || matches!(
                        &entry.state,
                        EntryState::PlayerReady { player, observed }
                            if *observed != PlayerObservedState::capture(player)
                    )
            })
    }

    /// Returns the mounted per-instance element keys of all focusable ready embedded
    /// players in `document`, preserving exact document order (including repeated
    /// embeds of the same destination) using monotonic `stable_id`s (#599 G1).
    #[must_use]
    pub(crate) fn player_element_keys_stable(
        &self,
        document: &str,
        embeds: &[MediaEmbed],
        stable_id_for_block: impl Fn(usize) -> u64,
    ) -> Vec<String> {
        let inner = lock(&self.shared.inner);
        let mut keys = Vec::new();
        for embed in embeds {
            let key = MediaKey {
                document: document.to_owned(),
                destination: embed.destination.clone(),
            };
            if matches!(
                inner.slots.get(&key).map(|e| &e.state),
                Some(EntryState::PlayerReady { player, .. }) if player.failure().is_none()
            ) {
                let elem = media_instance_element_key_stable(
                    document,
                    embed,
                    stable_id_for_block(embed.block_index),
                );
                if !keys.contains(&elem) {
                    keys.push(elem);
                }
            }
        }
        keys
    }

    /// Returns the active [`EmbeddedPlayer`] for `(document, destination)`, if ready.
    #[must_use]
    pub(crate) fn player(&self, document: &str, destination: &str) -> Option<EmbeddedPlayer> {
        match self.snapshot(document, destination) {
            Some(MediaSlot::PlayerReady { player, .. }) => Some(player),
            _ => None,
        }
    }

    /// Returns `true` when every slot has settled (`ImageReady`, `PlayerReady`, or `Failed`).
    #[must_use]
    pub(crate) fn is_settled(&self) -> bool {
        let inner = lock(&self.shared.inner);
        inner.queued_fetches.is_empty()
            && inner.in_flight_fetches == 0
            && inner.slots.values().all(|entry| {
                entry.upgrade.is_none()
                    && matches!(
                        entry.state,
                        EntryState::ImageReady { .. }
                            | EntryState::PlayerReady { .. }
                            | EntryState::Failed { .. }
                    )
            })
    }

    /// Releases idle queue capacity during Rune window rest without evicting
    /// active rendered images or probed header dimensions.
    pub(crate) fn trim_idle_capacity(&self) {
        let mut inner = lock(&self.shared.inner);
        let target = inner.queued_fetches.len().max(8);
        if inner.queued_fetches.capacity() > target.saturating_mul(2) {
            inner.queued_fetches.shrink_to(target);
        }
    }
}
