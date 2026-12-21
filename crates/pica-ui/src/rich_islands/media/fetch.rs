//! Bounded off-thread media probing, audio clip decoding, and decoded-image LRU eviction.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::Path;
use std::sync::Arc;

use pica_media::{Container, MAX_AUDIO_BYTES, MAX_VIDEO_BYTES, MediaKind, probe_reader};
use rune::{AudioClip, AudioClipError, AudioTrim, ImageLimits, Waker, task};

use crate::i18n::tr;
use crate::rich_islands::async_store::lock;
use crate::rich_islands::svg_raster::{RasterizedSvg, rasterize_svg_bytes};

use super::player::*;
use super::store::*;
use super::*;

pub(super) fn drain_queued_fetches(inner: &mut MediaInner, out: &mut Vec<FetchJob>) {
    if inner.queued_fetches.is_empty() {
        return;
    }
    // Count encoded images waiting for a decoder as occupied read slots.
    // Otherwise each completed read starts the next file even while the UI
    // defers decoding during scroll. A file can be up to 16 MiB.
    let staged = inner
        .slots
        .values()
        .filter(|entry| {
            matches!(entry.state, EntryState::FetchedImage { .. })
                || matches!(entry.upgrade, Some(UpgradeState::FetchedImage { .. }))
        })
        .take(MAX_IN_FLIGHT_FETCHES)
        .count();
    while inner.in_flight_fetches + staged < MAX_IN_FLIGHT_FETCHES {
        let Some(job) = inner.queued_fetches.pop_front() else {
            break;
        };
        let is_current = inner
            .slots
            .get(&job.key)
            .is_some_and(|entry| entry.generation == job.generation);
        if !is_current {
            continue;
        }
        inner.in_flight_fetches = inner.in_flight_fetches.saturating_add(1);
        out.push(job);
    }
}

pub(super) fn prune_unwanted_slots(inner: &mut MediaInner) -> bool {
    let wanted: BTreeSet<MediaKey> = inner
        .wanted
        .values()
        .flat_map(|keys| keys.iter().cloned())
        .collect();
    inner.queued_fetches.retain(|job| wanted.contains(&job.key));
    let dropped: Vec<MediaKey> = inner
        .slots
        .keys()
        .filter(|key| !wanted.contains(*key))
        .cloned()
        .collect();
    let mut changed = false;
    for key in dropped {
        if let Some(removed) = inner.slots.remove(&key) {
            removed.state.stop_if_player();
            changed = true;
        }
    }
    changed
}

/// Decode limits for inline Markdown images: preserves GIF/WebP/APNG animation
/// within bounded memory via Rune's streaming threshold (`with_stream_animations_over`),
/// while enforcing max side, pixel, and allocation ceilings (#545).
pub(super) fn decode_limits() -> ImageLimits {
    ImageLimits::new()
        .with_max_side(PREVIEW_MAX_SIDE)
        .with_max_pixels(PREVIEW_MAX_PIXELS)
        .with_max_alloc(PREVIEW_MAX_ALLOC)
        .with_stream_animations_over(STREAM_ANIMATIONS_OVER_BYTES)
}

/// Static first-frame fallback limits used when an animated image exceeds the
/// per-image animation budget or fails animated allocation limits (#545).
pub(super) fn static_fallback_limits() -> ImageLimits {
    ImageLimits::new()
        .with_max_side(PREVIEW_MAX_SIDE)
        .with_max_pixels(PREVIEW_MAX_PIXELS)
        .with_max_alloc(PREVIEW_MAX_ALLOC)
        .with_first_frame_only(true)
}

/// Probes natural `[width, height]` pixel dimensions from bounded image file
/// headers only (never reading or decoding full pixel buffers).
pub(super) fn probe_dimensions_batch(
    media: &pica_workspace::MediaFiles,
    destinations: &[String],
) -> Vec<(String, [u32; 2])> {
    let mut out = Vec::new();
    for dest in destinations {
        let Some(relative) = local_destination(dest) else {
            continue;
        };
        let Some(path) = media.resolve_local_preview(relative) else {
            continue;
        };
        if let Some(size) = pica_media::probe_image_dimensions_file(&path) {
            out.push((dest.clone(), size));
        }
    }
    out
}

pub(super) fn fetch_and_probe(job: &FetchJob) -> FetchedOutcome {
    let Some(relative) = local_destination(&job.key.destination) else {
        return FetchedOutcome::Failed {
            message: REMOTE_MESSAGE.to_owned(),
            kind: None,
        };
    };
    let Some(path) = job.media.resolve_local_preview(relative) else {
        return FetchedOutcome::Failed {
            message: tr("media.missing"),
            kind: None,
        };
    };
    let mut file = match File::open(&path) {
        Ok(file) => file,
        Err(_) => {
            return FetchedOutcome::Failed {
                message: tr("media.missing"),
                kind: None,
            };
        }
    };
    let metadata = match file.metadata() {
        Ok(meta) if meta.is_file() => meta,
        _ => {
            return FetchedOutcome::Failed {
                message: tr("media.corrupt"),
                kind: None,
            };
        }
    };
    let probe = match probe_reader(&mut file) {
        Ok(Some(probe)) => probe,
        Ok(None) => {
            return FetchedOutcome::Failed {
                message: tr("media.unrecognised"),
                kind: None,
            };
        }
        Err(_) => {
            return FetchedOutcome::Failed {
                message: tr("media.corrupt"),
                kind: None,
            };
        }
    };

    match probe.kind {
        MediaKind::Image => {
            let is_svg = probe.container == Container::Svg;
            let natural_size = probe.raster_size;
            match read_bounded_after_seek(&mut file, metadata.len(), MAX_ENCODED_IMAGE_BYTES) {
                Ok(bytes) => FetchedOutcome::ImageBytes {
                    bytes,
                    is_svg,
                    natural_size,
                },
                Err(message) => FetchedOutcome::Failed {
                    message,
                    kind: Some(MediaKind::Image),
                },
            }
        }
        MediaKind::Audio => load_audio_player(
            &mut file,
            &path,
            metadata.len(),
            job.waker.clone(),
            job.silent_audio,
        ),
        MediaKind::Video => {
            if metadata.len() > MAX_VIDEO_BYTES {
                return FetchedOutcome::Failed {
                    message: format!("video exceeds the {MAX_VIDEO_BYTES}-byte size limit"),
                    kind: Some(MediaKind::Video),
                };
            }
            FetchedOutcome::Player(EmbeddedPlayer::video_file(path, job.waker.clone()))
        }
    }
}

pub(super) fn load_audio_player(
    file: &mut File,
    path: &Path,
    file_len: u64,
    waker: Waker,
    silent: bool,
) -> FetchedOutcome {
    if file_len > MAX_AUDIO_BYTES {
        return FetchedOutcome::Failed {
            message: format!("audio exceeds the {MAX_AUDIO_BYTES}-byte size limit"),
            kind: Some(MediaKind::Audio),
        };
    }
    if file_len <= MAX_AUDIO_CLIP_BYTES
        && let Ok(bytes) = read_bounded_after_seek(file, file_len, MAX_AUDIO_CLIP_BYTES)
    {
        let ext = path.extension().and_then(|e| e.to_str());
        match AudioClip::decode_with_hint(bytes.to_vec(), ext, AudioTrim::Auto) {
            Ok(clip) => {
                return match EmbeddedPlayer::audio_clip(clip, path.to_path_buf(), waker, silent) {
                    Ok(player) => FetchedOutcome::Player(player),
                    Err(err) => FetchedOutcome::Failed {
                        message: err,
                        kind: Some(MediaKind::Audio),
                    },
                };
            }
            Err(AudioClipError::TooLarge(_) | AudioClipError::Unsupported(_)) => {
                // Fall through to streaming `Player::audio`.
            }
            Err(_) => {
                return FetchedOutcome::Failed {
                    message: tr("media.corrupt"),
                    kind: Some(MediaKind::Audio),
                };
            }
        }
    }
    FetchedOutcome::Player(EmbeddedPlayer::audio_stream(path.to_path_buf(), waker))
}

pub(super) fn read_bounded_after_seek(
    file: &mut File,
    len: u64,
    limit: u64,
) -> Result<Arc<[u8]>, String> {
    if len > limit {
        return Err(format!("file exceeds the {limit}-byte limit"));
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|err| format!("cannot rewind media file: {err}"))?;
    let mut bytes = Vec::with_capacity(len.min(limit) as usize);
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("cannot read media file: {err}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("file exceeds the {limit}-byte limit"));
    }
    Ok(bytes.into())
}

/// Evicts oldest ready image slots (preferring un-wanted slots first) until
/// decoded RGBA bytes are at or below `max_bytes`. Returns `(evicted_bytes, remaining_bytes)`.
pub(super) fn evict_ready_images_to_budget(
    inner: &mut MediaInner,
    max_bytes: usize,
) -> (usize, usize) {
    let mut total_decoded = 0_usize;
    let mut ready_images: Vec<(u64, MediaKey, usize)> = Vec::new();
    for (key, entry) in &inner.slots {
        if let EntryState::ImageReady { cost, .. } = &entry.state {
            total_decoded = total_decoded.saturating_add(*cost);
            ready_images.push((entry.last_used, key.clone(), *cost));
        }
    }
    let before = total_decoded;
    if total_decoded > max_bytes {
        let wanted: BTreeSet<MediaKey> = inner
            .wanted
            .values()
            .flat_map(|keys| keys.iter().cloned())
            .collect();
        ready_images.sort_by_key(|(used, _, _)| *used);
        // First evict slots no active window wants; if still over budget, evict oldest.
        for pass in [false, true] {
            for (_, key, cost) in &ready_images {
                if total_decoded <= max_bytes {
                    break;
                }
                if !pass && wanted.contains(key) {
                    continue;
                }
                if inner.slots.remove(key).is_some() {
                    total_decoded = total_decoded.saturating_sub(*cost);
                }
            }
        }
    }
    (before.saturating_sub(total_decoded), total_decoded)
}

impl MediaIslandStore {
    pub(super) fn spawn_svg_raster(&self, job: SvgRasterJob) {
        let on_err = job.store.clone();
        let key = job.key.clone();
        let generation = job.generation;
        let is_upgrade = job.is_upgrade;
        let work = move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                rasterize_svg_bytes(&job.bytes, job.size_pt, job.scale)
            }))
            .unwrap_or_else(|_| Err("SVG rasterizer panicked".to_owned()));
            job.store
                .land_svg(&job.key, job.generation, job.is_upgrade, outcome, true);
        };
        if task::spawn("pica-media-svg", work).is_err() {
            on_err.land_svg(
                &key,
                generation,
                is_upgrade,
                Err("the background SVG task could not start".to_owned()),
                false,
            );
        }
    }

    pub(super) fn land_svg(
        &self,
        key: &MediaKey,
        generation: u64,
        is_upgrade: bool,
        result: Result<RasterizedSvg, String>,
        wake: bool,
    ) {
        let mut should_wake = false;
        {
            let mut inner = lock(&self.shared.inner);
            let still_current = inner
                .slots
                .get(key)
                .is_some_and(|entry| entry.generation == generation);
            let still_wanted = inner.wanted.values().any(|keys| keys.contains(key));
            if still_current
                && still_wanted
                && let Some(entry) = inner.slots.get_mut(key)
            {
                if is_upgrade {
                    entry.upgrade = Some(UpgradeState::RasterizedSvg {
                        result: Some(result),
                    });
                } else {
                    entry.state = EntryState::RasterizedSvg {
                        result: Some(result),
                    };
                }
                entry.needs_commit = true;
                should_wake = true;
            }
        }
        if should_wake && wake {
            (self.shared.proxy_waker)();
        }
    }

    pub(super) fn spawn(&self, job: FetchJob) {
        // Only running jobs own the store. Its waiting queue must not own itself.
        let store = self.clone();
        let key = job.key.clone();
        let generation = job.generation;
        let work = move || {
            let outcome = fetch_and_probe(&job);
            store.land(&job.key, job.generation, outcome, true);
        };
        if task::spawn("pica-media-island", work).is_err() {
            self.land(
                &key,
                generation,
                FetchedOutcome::Failed {
                    message: "the background media task could not start".to_owned(),
                    kind: None,
                },
                false,
            );
        }
    }

    pub(super) fn land(
        &self,
        key: &MediaKey,
        generation: u64,
        outcome: FetchedOutcome,
        wake: bool,
    ) {
        let mut next_jobs = Vec::new();
        let mut should_wake = false;
        {
            let mut inner = lock(&self.shared.inner);
            inner.in_flight_fetches = inner.in_flight_fetches.saturating_sub(1);
            let matching_entry = inner
                .slots
                .get(key)
                .filter(|entry| entry.generation == generation)
                .map(|entry| entry.upgrade.is_some());
            match matching_entry {
                None => {
                    if let FetchedOutcome::Player(player) = outcome {
                        player.stop();
                    }
                }
                Some(is_upgrade) => {
                    let still_wanted = inner.wanted.values().any(|keys| keys.contains(key));
                    if !still_wanted {
                        if let FetchedOutcome::Player(player) = outcome {
                            player.stop();
                        }
                        inner.slots.remove(key);
                        inner.pending_commit = true;
                    } else if is_upgrade {
                        match outcome {
                            FetchedOutcome::ImageBytes {
                                bytes,
                                is_svg,
                                natural_size,
                            } => {
                                if let Some(sz) = natural_size
                                    && inner.dimensions.insert(key.clone(), sz) != Some(sz)
                                {
                                    inner.dimensions_epoch =
                                        inner.dimensions_epoch.saturating_add(1);
                                }
                                if let Some(entry) = inner.slots.get_mut(key) {
                                    entry.upgrade =
                                        Some(UpgradeState::FetchedImage { bytes, is_svg });
                                }
                            }
                            FetchedOutcome::Player(player) => {
                                player.stop();
                                if let Some(entry) = inner.slots.get_mut(key) {
                                    entry.upgrade = None;
                                }
                            }
                            FetchedOutcome::Failed { .. } => {
                                if let Some(entry) = inner.slots.get_mut(key) {
                                    entry.upgrade = None;
                                }
                            }
                        }
                    } else {
                        let (state, visible_landed) = match outcome {
                            FetchedOutcome::ImageBytes {
                                bytes,
                                is_svg,
                                natural_size,
                            } => {
                                let dims_changed = natural_size.is_some_and(|sz| {
                                    let diff = inner.dimensions.insert(key.clone(), sz) != Some(sz);
                                    if diff {
                                        inner.dimensions_epoch =
                                            inner.dimensions_epoch.saturating_add(1);
                                    }
                                    diff
                                });
                                (EntryState::FetchedImage { bytes, is_svg }, dims_changed)
                            }
                            FetchedOutcome::Player(player) => {
                                let observed = PlayerObservedState::capture(&player);
                                (EntryState::PlayerReady { player, observed }, true)
                            }
                            FetchedOutcome::Failed { message, kind } => {
                                (EntryState::Failed { message, kind }, true)
                            }
                        };
                        if let Some(entry) = inner.slots.get_mut(key) {
                            entry.state = state;
                            if visible_landed {
                                entry.needs_commit = true;
                            }
                        }
                    }
                    should_wake = true;
                }
            }
            drain_queued_fetches(&mut inner, &mut next_jobs);
        }
        for job in next_jobs {
            self.spawn(job);
        }
        if should_wake && wake {
            (self.shared.proxy_waker)();
        }
    }
}
