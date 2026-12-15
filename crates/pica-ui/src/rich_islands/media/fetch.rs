//! Bounded off-thread media probing, audio clip decoding, and decoded-image LRU eviction.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::Path;
use std::sync::Arc;

use pica_media::{Container, MAX_AUDIO_BYTES, MAX_VIDEO_BYTES, MediaKind, probe_reader};
use rune::{AudioClip, AudioClipError, AudioTrim, ImageLimits, Waker};

use crate::i18n::tr;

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
            match read_bounded_after_seek(&mut file, metadata.len(), MAX_ENCODED_IMAGE_BYTES) {
                Ok(bytes) => FetchedOutcome::ImageBytes { bytes, is_svg },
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
