//! The AVFoundation backend and its players.

use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker};
use objc2_av_foundation::{AVPlayer, AVPlayerItem, AVPlayerItemStatus, AVPlayerItemVideoOutput};
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetHeight, CVPixelBufferGetWidth, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};
use pica_media::{
    FramePixels, MediaBackend, MediaKind, MediaPlayer, MediaSource, OpenError, PlaybackState,
    PlayerSnapshot, VideoFrame,
};

use crate::time::{cm_time, duration, seconds, zero};

/// How close to the end counts as having ended.
const END_SLACK: f64 = 0.05;

/// Plays files with `AVPlayer`.
#[derive(Clone, Copy, Debug, Default)]
pub struct AvfBackend;

impl MediaBackend for AvfBackend {
    fn open(&self, source: &MediaSource) -> Result<Box<dyn MediaPlayer>, OpenError> {
        let Some(mtm) = MainThreadMarker::new() else {
            return Err(OpenError::Corrupt(
                "players must be opened on the main thread".into(),
            ));
        };
        let Some(path) = source.path.to_str() else {
            return Err(OpenError::Corrupt("the path is not valid UTF-8".into()));
        };
        let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path), false);
        // SAFETY: called on the main thread (`mtm`) with a valid file URL.
        let item = unsafe { AVPlayerItem::playerItemWithURL(&url, mtm) };
        let output = (source.probe.kind == MediaKind::Video).then(video_output);
        if let Some(output) = &output {
            // SAFETY: both objects are alive and used on the main thread.
            unsafe { item.addOutput(output) };
        }
        // SAFETY: main thread (`mtm`); `item` is a valid player item.
        let player = unsafe { AVPlayer::playerWithPlayerItem(Some(&item), mtm) };
        Ok(Box::new(AvfPlayer {
            player,
            item,
            output,
            wants_play: false,
        }))
    }
}

/// An output that delivers bi-planar full-range 4:2:0 frames: the only pixel
/// format GPUI's Metal renderer accepts for a surface (any other format makes
/// it skip the whole window frame).
fn video_output() -> Retained<AVPlayerItemVideoOutput> {
    let format = NSNumber::new_u32(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
    // SAFETY: `CFString` and `NSString` are toll-free bridged, so the CoreVideo
    // key constant is a valid `NSString` for the lifetime of the process.
    let key: &NSString =
        unsafe { &*(kCVPixelBufferPixelFormatTypeKey as *const CFString as *const NSString) };
    let value: Retained<AnyObject> = format.into();
    let attributes = NSDictionary::from_retained_objects(&[key], &[value]);
    // SAFETY: `attributes` maps a CoreVideo key to an `NSNumber`, as required.
    unsafe {
        AVPlayerItemVideoOutput::initWithPixelBufferAttributes(
            AVPlayerItemVideoOutput::alloc(),
            Some(&attributes),
        )
    }
}

struct AvfPlayer {
    player: Retained<AVPlayer>,
    item: Retained<AVPlayerItem>,
    output: Option<Retained<AVPlayerItemVideoOutput>>,
    /// Play was requested and the end has not been reached since.
    wants_play: bool,
}

impl AvfPlayer {
    fn position_seconds(&self) -> f64 {
        // SAFETY: reading a property of a live item on the main thread.
        seconds(unsafe { self.item.currentTime() }).unwrap_or(0.0)
    }

    fn duration_seconds(&self) -> Option<f64> {
        // SAFETY: as above.
        seconds(unsafe { self.item.duration() }).filter(|total| *total > 0.0)
    }

    fn at_end(&self) -> bool {
        self.duration_seconds()
            .is_some_and(|total| self.position_seconds() >= total - END_SLACK)
    }

    /// Why the item failed: a file the system cannot play versus a damaged one.
    fn failure(&self) -> OpenError {
        // SAFETY: reading properties of a live item/asset on the main thread.
        let (message, playable) = unsafe {
            (
                self.item
                    .error()
                    .map(|error| error.localizedDescription().to_string())
                    .unwrap_or_default(),
                self.item.asset().isPlayable(),
            )
        };
        if playable {
            OpenError::Corrupt(message)
        } else {
            OpenError::Unsupported(message)
        }
    }
}

impl MediaPlayer for AvfPlayer {
    fn play(&mut self) {
        if self.at_end() {
            self.seek(Duration::ZERO);
        }
        self.wants_play = true;
        // SAFETY: main-thread call on a live player.
        unsafe { self.player.play() };
    }

    fn pause(&mut self) {
        self.wants_play = false;
        // SAFETY: as above.
        unsafe { self.player.pause() };
    }

    fn seek(&mut self, position: Duration) {
        let target = self.duration_seconds().map_or(position, |total| {
            position.min(Duration::from_secs_f64(total))
        });
        // SAFETY: as above; the time is a valid `CMTime`.
        unsafe { self.player.seekToTime(cm_time(target)) };
    }

    fn seek_exact(&mut self, position: Duration) {
        let target = self.duration_seconds().map_or(position, |total| {
            position.min(Duration::from_secs_f64(total))
        });
        // SAFETY: as above; zero tolerances ask for a sample-accurate seek.
        unsafe {
            self.player
                .seekToTime_toleranceBefore_toleranceAfter(cm_time(target), zero(), zero());
        }
    }

    fn set_volume(&mut self, volume: f32) {
        // SAFETY: as above.
        unsafe { self.player.setVolume(volume.clamp(0.0, 1.0)) };
    }

    fn set_muted(&mut self, muted: bool) {
        // SAFETY: as above.
        unsafe { self.player.setMuted(muted) };
    }

    fn snapshot(&mut self) -> PlayerSnapshot {
        // SAFETY: reading properties of live objects on the main thread.
        let (status, rate, size, volume, muted) = unsafe {
            (
                self.item.status(),
                self.player.rate(),
                self.item.presentationSize(),
                self.player.volume(),
                self.player.isMuted(),
            )
        };
        let state = if status == AVPlayerItemStatus::Failed {
            PlaybackState::Failed(self.failure())
        } else if status != AVPlayerItemStatus::ReadyToPlay {
            PlaybackState::Loading
        } else if rate > 0.0 {
            PlaybackState::Playing
        } else if self.wants_play && self.at_end() {
            self.wants_play = false;
            PlaybackState::Ended
        } else {
            PlaybackState::Paused
        };
        let video_size = (size.width >= 1.0 && size.height >= 1.0)
            .then(|| (size.width.round() as u32, size.height.round() as u32));
        PlayerSnapshot {
            state,
            position: Duration::from_secs_f64(self.position_seconds()),
            // SAFETY: as above.
            duration: duration(unsafe { self.item.duration() }).filter(|d| !d.is_zero()),
            video_size,
            volume,
            muted,
        }
    }

    fn take_frame(&mut self) -> Option<VideoFrame> {
        let output = self.output.as_ref()?;
        // SAFETY: `output` is attached to the live item and used on the main
        // thread; `copyPixelBuffer…` accepts a null out-pointer for the
        // display time.
        let buffer = unsafe {
            let now = self.item.currentTime();
            if !output.hasNewPixelBufferForItemTime(now) {
                return None;
            }
            output.copyPixelBufferForItemTime_itemTimeForDisplay(now, std::ptr::null_mut())?
        };
        let buffer: CFRetained<CVPixelBuffer> = buffer.into();
        let width = CVPixelBufferGetWidth(&buffer);
        let height = CVPixelBufferGetHeight(&buffer);
        Some(VideoFrame {
            width: u32::try_from(width).ok()?,
            height: u32::try_from(height).ok()?,
            pixels: FramePixels::CoreVideo(buffer),
        })
    }
}

impl Drop for AvfPlayer {
    fn drop(&mut self) {
        // SAFETY: main-thread calls on live objects; afterwards the player no
        // longer references the item and the item no longer the output, so
        // dropping the `Retained` handles releases every resource.
        unsafe {
            self.player.pause();
            self.player.replaceCurrentItemWithPlayerItem(None);
            if let Some(output) = &self.output {
                self.item.removeOutput(output);
            }
        }
    }
}
