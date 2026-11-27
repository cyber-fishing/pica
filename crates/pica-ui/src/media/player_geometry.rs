//! Where a player island's controls are, and what a point on it means. Pure
//! arithmetic in the island's own coordinates (origin at its top-left), so
//! layout, paint and hit testing agree and none needs a window.

use pica_media::{MediaKind, fit_video};

use super::{PlayerView, ViewState};
use crate::canvas::Rect;

/// Height of an audio player.
pub(crate) const AUDIO_HEIGHT: f32 = 56.0;
/// The tallest a video player grows.
pub(crate) const VIDEO_MAX_HEIGHT: f32 = 480.0;
/// Height of the control bar laid over the bottom of a video.
const BAR_HEIGHT: f32 = 40.0;
/// The narrowest a video island is made, so its controls stay usable.
const MIN_WIDTH: f32 = 280.0;
/// Width from which the volume controls are shown.
const VOLUME_MIN_WIDTH: f32 = 380.0;
const PAD: f32 = 10.0;
const BUTTON: f32 = 28.0;
const GAP: f32 = 8.0;
const TIME_WIDTH: f32 = 92.0;
const MIN_PROGRESS: f32 = 40.0;
const VOLUME_WIDTH: f32 = 60.0;

/// The box a player occupies in `room` pixels of width.
pub(crate) fn player_size(view: &PlayerView, room: f32) -> (f32, f32) {
    match view.kind {
        MediaKind::Video => {
            let size = match &view.state {
                ViewState::Ready(_) => view.video_size(),
                _ => None,
            };
            let (width, height) = fit_video(size, room, VIDEO_MAX_HEIGHT);
            (width.max(MIN_WIDTH.min(room)), height)
        }
        _ => (room, AUDIO_HEIGHT),
    }
}

/// What a point on an island means.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Hit {
    /// The play/pause button.
    Play,
    /// The progress track, as a fraction of its length.
    Progress(f32),
    /// The mute button.
    Mute,
    /// The volume track, as a fraction of its length.
    Volume(f32),
    /// Anywhere else on the island.
    Surface,
}

/// The control rectangles of one island.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Controls {
    /// The island.
    pub bounds: Rect,
    /// The control bar (the whole island for audio).
    pub bar: Rect,
    /// The play/pause button.
    pub play: Rect,
    /// The progress hit area; the painted track is a thin line in its middle.
    pub progress: Rect,
    /// The `m:ss / m:ss` label.
    pub time: Rect,
    /// The mute button, when the island is wide enough.
    pub mute: Option<Rect>,
    /// The volume hit area, when the island is wide enough.
    pub volume: Option<Rect>,
    /// The video area above the bar (the whole island for audio is empty).
    pub picture: Rect,
}

impl Controls {
    /// Lays the controls out inside an island `w` by `h`.
    pub(crate) fn new(kind: MediaKind, w: f32, h: f32) -> Self {
        let bounds = Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
        };
        let bar_height = if kind == MediaKind::Video {
            BAR_HEIGHT.min(h)
        } else {
            h
        };
        let bar = Rect {
            x: 0.0,
            y: h - bar_height,
            w,
            h: bar_height,
        };
        let middle = bar.y + (bar.h - BUTTON) / 2.0;
        let play = Rect {
            x: PAD,
            y: middle,
            w: BUTTON,
            h: BUTTON,
        };
        let mut right = w - PAD;
        let (mut mute, mut volume) = (None, None);
        if w >= VOLUME_MIN_WIDTH {
            right -= VOLUME_WIDTH;
            volume = Some(Rect {
                x: right,
                y: bar.y,
                w: VOLUME_WIDTH,
                h: bar.h,
            });
            right -= BUTTON;
            mute = Some(Rect {
                x: right,
                y: middle,
                w: BUTTON,
                h: BUTTON,
            });
            right -= GAP;
        }
        let left = play.x + play.w + GAP;
        // A narrow island drops the time label before the progress track
        // becomes unusable.
        let time_width = if right - TIME_WIDTH - GAP - left >= MIN_PROGRESS {
            TIME_WIDTH
        } else {
            0.0
        };
        right -= time_width;
        let time = Rect {
            x: right,
            y: bar.y,
            w: time_width,
            h: bar.h,
        };
        if time_width > 0.0 {
            right -= GAP;
        }
        let progress = Rect {
            x: left,
            y: bar.y,
            w: (right - left).max(0.0),
            h: bar.h,
        };
        Self {
            bounds,
            bar,
            play,
            progress,
            time,
            mute,
            volume,
            picture: Rect {
                x: 0.0,
                y: 0.0,
                w,
                h: if kind == MediaKind::Video { h } else { 0.0 },
            },
        }
    }

    /// What the point `(x, y)` in island coordinates is on, or `None` when it
    /// is outside the island.
    pub(crate) fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        if !contains(self.bounds, x, y) {
            return None;
        }
        let fraction = |rect: Rect| ((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
        Some(if contains(self.play, x, y) {
            Hit::Play
        } else if contains(self.progress, x, y) {
            Hit::Progress(fraction(self.progress))
        } else if self.mute.is_some_and(|rect| contains(rect, x, y)) {
            Hit::Mute
        } else if let Some(rect) = self.volume.filter(|rect| contains(*rect, x, y)) {
            Hit::Volume(fraction(rect))
        } else {
            Hit::Surface
        })
    }

    /// The fraction of the progress track at `x`, clamped; used while a drag
    /// continues outside the track.
    pub(crate) fn progress_fraction(&self, x: f32) -> f32 {
        ((x - self.progress.x) / self.progress.w.max(1.0)).clamp(0.0, 1.0)
    }

    /// The fraction of the volume track at `x`, clamped.
    pub(crate) fn volume_fraction(&self, x: f32) -> Option<f32> {
        let rect = self.volume?;
        Some(((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0))
    }
}

fn contains(rect: Rect, x: f32, y: f32) -> bool {
    x >= rect.x && x < rect.x + rect.w && y >= rect.y && y < rect.y + rect.h
}

#[cfg(test)]
mod tests {
    use pica_media::PlaybackState;

    use super::*;

    fn ready(kind: MediaKind, size: Option<(u32, u32)>) -> PlayerView {
        PlayerView {
            kind,
            state: ViewState::Ready(pica_media::PlayerSnapshot {
                state: PlaybackState::Paused,
                position: std::time::Duration::ZERO,
                duration: None,
                video_size: size,
                volume: 1.0,
                muted: false,
            }),
        }
    }

    #[test]
    fn audio_is_full_width_and_video_keeps_its_aspect() {
        assert_eq!(
            player_size(&ready(MediaKind::Audio, None), 600.0),
            (600.0, AUDIO_HEIGHT)
        );
        assert_eq!(
            player_size(&ready(MediaKind::Video, Some((1920, 1080))), 600.0),
            (600.0, 337.5)
        );
        // Unknown size reserves 16:9; a tiny video still gets usable controls.
        let loading = PlayerView {
            kind: MediaKind::Video,
            state: ViewState::Loading,
        };
        let (w, h) = player_size(&loading, 600.0);
        assert!((w / h - 16.0 / 9.0).abs() < 0.01);
        assert_eq!(
            player_size(&ready(MediaKind::Video, Some((80, 60))), 600.0).0,
            MIN_WIDTH
        );
        assert_eq!(
            player_size(&ready(MediaKind::Video, Some((80, 60))), 100.0).0,
            100.0
        );
    }

    #[test]
    fn controls_do_not_overlap_and_stay_inside() {
        for (kind, w, h) in [
            (MediaKind::Audio, 600.0, AUDIO_HEIGHT),
            (MediaKind::Video, 640.0, 360.0),
            (MediaKind::Video, 280.0, 160.0),
            (MediaKind::Audio, 120.0, AUDIO_HEIGHT),
        ] {
            let controls = Controls::new(kind, w, h);
            let rects = [
                Some(controls.play),
                Some(controls.progress),
                Some(controls.time),
                controls.mute,
                controls.volume,
            ];
            let mut previous_right = 0.0;
            for rect in rects.into_iter().flatten() {
                assert!(
                    rect.w >= 0.0 && rect.x >= 0.0 && rect.x + rect.w <= w + 0.01,
                    "{kind:?} {w}"
                );
                assert!(rect.y >= 0.0 && rect.y + rect.h <= h + 0.01);
                if rect.w > 0.0 && rect.x < previous_right - 0.01 {
                    panic!("overlap at {rect:?} in {kind:?} {w}");
                }
                previous_right = rect.x + rect.w;
            }
        }
        assert!(
            Controls::new(MediaKind::Video, 280.0, 160.0)
                .volume
                .is_none()
        );
        assert!(
            Controls::new(MediaKind::Video, 640.0, 360.0)
                .volume
                .is_some()
        );
    }

    #[test]
    fn points_map_to_controls_and_fractions() {
        let controls = Controls::new(MediaKind::Audio, 600.0, AUDIO_HEIGHT);
        assert_eq!(controls.hit(20.0, 28.0), Some(Hit::Play));
        let progress = controls.progress;
        let Some(Hit::Progress(half)) = controls.hit(progress.x + progress.w / 2.0, 28.0) else {
            panic!("progress");
        };
        assert!((half - 0.5).abs() < 0.01);
        let mute = controls.mute.unwrap();
        assert_eq!(controls.hit(mute.x + 1.0, mute.y + 1.0), Some(Hit::Mute));
        let volume = controls.volume.unwrap();
        let Some(Hit::Volume(full)) = controls.hit(volume.x + volume.w - 0.01, 28.0) else {
            panic!("volume");
        };
        assert!(full > 0.99);
        assert_eq!(
            controls.hit(volume.x + volume.w + 0.5, 28.0),
            Some(Hit::Surface)
        );
        assert_eq!(
            controls.hit(controls.time.x + 5.0, 28.0),
            Some(Hit::Surface)
        );
        assert_eq!(controls.hit(-1.0, 5.0), None);
        assert_eq!(controls.progress_fraction(-50.0), 0.0);
        assert_eq!(controls.progress_fraction(5000.0), 1.0);
    }

    #[test]
    fn a_video_bar_sits_at_the_bottom_and_the_picture_above_it_is_surface() {
        let controls = Controls::new(MediaKind::Video, 640.0, 360.0);
        assert_eq!(controls.bar.y, 360.0 - BAR_HEIGHT);
        assert_eq!(controls.hit(300.0, 100.0), Some(Hit::Surface));
        assert_eq!(controls.picture.h, 360.0);
    }
}
