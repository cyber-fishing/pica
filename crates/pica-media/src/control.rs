//! Pure player arithmetic: progress, seeking, volume, sizing, keyboard.

use std::time::Duration;

/// A player action the host performs after mapping a key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    /// Play when paused, pause when playing.
    TogglePlay,
    /// Seek by a signed number of seconds.
    SeekBy(i32),
    /// Change the volume by a signed fraction.
    VolumeBy(f32),
    /// Toggle mute.
    ToggleMute,
}

/// Seconds a plain arrow key seeks.
const SEEK_SECONDS: i32 = 5;
/// Seconds an arrow key seeks while Shift is held.
const SEEK_SECONDS_LONG: i32 = 15;
/// How much one volume key press changes the volume.
const VOLUME_STEP: f32 = 0.1;

/// Maps a GPUI key name to a player command. Modified keys (other than Shift
/// on the seek arrows) are left to the editor.
#[must_use]
pub fn key_command(key: &str, shift: bool, other_modifiers: bool) -> Option<Command> {
    if other_modifiers {
        return None;
    }
    let seek = if shift {
        SEEK_SECONDS_LONG
    } else {
        SEEK_SECONDS
    };
    match key {
        "space" | " " => Some(Command::TogglePlay),
        "left" => Some(Command::SeekBy(-seek)),
        "right" => Some(Command::SeekBy(seek)),
        "up" => Some(Command::VolumeBy(VOLUME_STEP)),
        "down" => Some(Command::VolumeBy(-VOLUME_STEP)),
        "m" => Some(Command::ToggleMute),
        _ => None,
    }
}

/// `position / duration` in `0.0..=1.0`; `0.0` while the duration is unknown.
#[must_use]
pub fn fraction_of(position: Duration, duration: Option<Duration>) -> f32 {
    match duration {
        Some(total) if !total.is_zero() => {
            (position.as_secs_f32() / total.as_secs_f32()).clamp(0.0, 1.0)
        }
        _ => 0.0,
    }
}

/// The position `fraction` of the way through `duration`.
#[must_use]
pub fn position_at(fraction: f32, duration: Option<Duration>) -> Duration {
    let Some(total) = duration else {
        return Duration::ZERO;
    };
    if !fraction.is_finite() || fraction <= 0.0 {
        return Duration::ZERO;
    }
    if fraction >= 1.0 {
        return total;
    }
    let scaled = total.as_secs_f64() * f64::from(fraction);
    Duration::try_from_secs_f64(scaled).map_or(total, |pos| pos.min(total))
}

/// `position` moved by `seconds`, clamped to the playable range.
#[must_use]
pub fn step_position(position: Duration, seconds: i32, duration: Option<Duration>) -> Duration {
    let step = Duration::from_secs(u64::from(seconds.unsigned_abs()));
    let moved = if seconds < 0 {
        position.saturating_sub(step)
    } else {
        position.saturating_add(step)
    };
    duration.map_or(moved, |total| moved.min(total))
}

/// `volume` changed by `delta`, clamped to `0.0..=1.0` and rounded to the
/// step so repeated presses do not drift.
#[must_use]
pub fn step_volume(volume: f32, delta: f32) -> f32 {
    let base = if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if !delta.is_finite() {
        return base;
    }
    (((base + delta) * 100.0).round() / 100.0).clamp(0.0, 1.0)
}

/// The box a video occupies: its natural aspect ratio fitted into
/// `available_width` and `max_height`, never upscaled past the natural size.
/// An unknown size reserves a 16:9 box, which may be scaled up, until the
/// real size arrives.
#[must_use]
pub fn fit_video(natural: Option<(u32, u32)>, available_width: f32, max_height: f32) -> (f32, f32) {
    let (width, height) = match natural {
        Some((w, h)) if w > 0 && h > 0 => (w as f32, h as f32),
        _ => (16.0, 9.0),
    };
    let known = matches!(natural, Some((w, h)) if w > 0 && h > 0);
    let avail_w = if available_width.is_finite() {
        available_width.max(1.0)
    } else {
        width
    };
    let max_h = if max_height.is_finite() {
        max_height.max(1.0)
    } else {
        height
    };
    let scale = (avail_w / width)
        .min(max_h / height)
        .min(if known { 1.0 } else { f32::INFINITY });
    if !scale.is_finite() || scale <= 0.0 {
        return (1.0, 1.0);
    }
    let fitted_w = (width * scale).clamp(1.0, avail_w);
    let fitted_h = (height * scale).clamp(1.0, max_h);
    (fitted_w, fitted_h)
}

/// `m:ss`, or `h:mm:ss` from one hour on.
#[must_use]
pub fn format_clock(time: Duration) -> String {
    let total = time.as_secs();
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(value: u64) -> Duration {
        Duration::from_secs(value)
    }

    #[test]
    fn progress_round_trips_and_handles_unknown_duration() {
        assert_eq!(fraction_of(secs(30), Some(secs(120))), 0.25);
        assert_eq!(position_at(0.25, Some(secs(120))), secs(30));
        assert_eq!(fraction_of(secs(5), None), 0.0);
        assert_eq!(fraction_of(secs(5), Some(Duration::ZERO)), 0.0);
        assert_eq!(fraction_of(secs(500), Some(secs(10))), 1.0);
        assert_eq!(position_at(f32::NAN, Some(secs(10))), Duration::ZERO);
        assert_eq!(position_at(2.0, Some(secs(10))), secs(10));
    }

    #[test]
    fn seeking_is_clamped_to_the_playable_range() {
        assert_eq!(step_position(secs(3), -5, Some(secs(60))), Duration::ZERO);
        assert_eq!(step_position(secs(58), 5, Some(secs(60))), secs(60));
        assert_eq!(step_position(secs(58), 5, None), secs(63));
    }

    #[test]
    fn volume_steps_do_not_drift() {
        let mut volume = 0.5;
        for _ in 0..3 {
            volume = step_volume(volume, 0.1);
        }
        assert_eq!(volume, 0.8);
        assert_eq!(step_volume(0.95, 0.1), 1.0);
        assert_eq!(step_volume(0.05, -0.1), 0.0);
    }

    #[test]
    fn video_is_fitted_without_upscaling_known_sizes() {
        assert_eq!(fit_video(Some((1920, 1080)), 640.0, 480.0), (640.0, 360.0));
        assert_eq!(fit_video(Some((320, 180)), 640.0, 480.0), (320.0, 180.0));
        assert_eq!(fit_video(Some((100, 1000)), 640.0, 400.0), (40.0, 400.0));
        let (w, h) = fit_video(None, 640.0, 480.0);
        assert!((w / h - 16.0 / 9.0).abs() < 1e-4);
        assert_eq!(fit_video(Some((0, 0)), 160.0, 480.0).0, 160.0);
    }

    #[test]
    fn keys_map_to_commands_and_modified_keys_are_ignored() {
        assert_eq!(
            key_command("space", false, false),
            Some(Command::TogglePlay)
        );
        assert_eq!(key_command("left", false, false), Some(Command::SeekBy(-5)));
        assert_eq!(key_command("right", true, false), Some(Command::SeekBy(15)));
        assert_eq!(
            key_command("up", false, false),
            Some(Command::VolumeBy(0.1))
        );
        assert_eq!(key_command("m", false, false), Some(Command::ToggleMute));
        assert_eq!(key_command("space", false, true), None);
        assert_eq!(key_command("a", false, false), None);
    }

    #[test]
    fn clock_text() {
        assert_eq!(format_clock(secs(5)), "0:05");
        assert_eq!(format_clock(secs(125)), "2:05");
        assert_eq!(format_clock(secs(3725)), "1:02:05");
    }
}
