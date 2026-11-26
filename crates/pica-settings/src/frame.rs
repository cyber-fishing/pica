//! The remembered window frame and fitting it onto the current screens.

use serde::{Deserialize, Serialize};

/// A rectangle in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
}

impl Rect {
    fn right(self) -> f32 {
        self.x + self.width
    }

    fn bottom(self) -> f32 {
        self.y + self.height
    }

    fn is_finite(self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|value| value.is_finite())
    }

    fn overlap_area(self, other: Self) -> f32 {
        let width = self.right().min(other.right()) - self.x.max(other.x);
        let height = self.bottom().min(other.bottom()) - self.y.max(other.y);
        if width > 0.0 && height > 0.0 {
            width * height
        } else {
            0.0
        }
    }

    /// This rectangle moved and shrunk to lie inside the display it overlaps
    /// most, never smaller than `min` (or the display, if that is smaller).
    /// `None` when it overlaps no display (a screen that was unplugged) or is
    /// not a usable rectangle.
    #[must_use]
    pub fn fitted(self, displays: &[Self], min: (f32, f32)) -> Option<Self> {
        if !self.is_finite() || self.width <= 0.0 || self.height <= 0.0 {
            return None;
        }
        let display = displays
            .iter()
            .copied()
            .map(|display| (display, self.overlap_area(display)))
            .filter(|(_, area)| *area > 0.0)
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(display, _)| display)?;
        let width = self.width.max(min.0).min(display.width);
        let height = self.height.max(min.1).min(display.height);
        Some(Self {
            x: self.x.clamp(display.x, display.right() - width),
            y: self.y.clamp(display.y, display.bottom() - height),
            width,
            height,
        })
    }
}

/// Whether the window was windowed, maximised or fullscreen when last seen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowMode {
    /// A normal window.
    #[default]
    Windowed,
    /// Zoomed to fill the screen.
    Maximized,
    /// Fullscreen.
    Fullscreen,
}

/// The last window frame. For a maximised or fullscreen window `rect` is the
/// size to restore to.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowFrame {
    /// The windowed (or restore) rectangle.
    pub rect: Rect,
    /// The window mode.
    #[serde(default)]
    pub mode: WindowMode,
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: (f32, f32) = (720.0, 480.0);

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_frame_inside_a_display_is_kept() {
        let display = rect(0.0, 0.0, 1920.0, 1080.0);
        let frame = rect(100.0, 80.0, 1200.0, 800.0);
        assert_eq!(frame.fitted(&[display], MIN), Some(frame));
    }

    #[test]
    fn a_frame_hanging_off_the_edge_is_pulled_back() {
        let display = rect(0.0, 0.0, 1440.0, 900.0);
        let fitted = rect(1000.0, 500.0, 1200.0, 800.0)
            .fitted(&[display], MIN)
            .expect("overlaps");
        assert_eq!(fitted, rect(240.0, 100.0, 1200.0, 800.0));
    }

    #[test]
    fn a_frame_larger_than_the_display_shrinks() {
        let display = rect(0.0, 0.0, 1024.0, 700.0);
        let fitted = rect(0.0, 0.0, 1600.0, 1000.0)
            .fitted(&[display], MIN)
            .expect("overlaps");
        assert_eq!(fitted, display);
    }

    #[test]
    fn the_display_with_most_overlap_wins() {
        let left = rect(0.0, 0.0, 1000.0, 800.0);
        let right = rect(1000.0, 0.0, 1000.0, 800.0);
        let fitted = rect(900.0, 0.0, 1000.0, 600.0)
            .fitted(&[left, right], MIN)
            .expect("overlaps");
        assert_eq!(fitted.x, 1000.0);
    }

    #[test]
    fn a_frame_on_an_unplugged_screen_is_dropped() {
        let display = rect(0.0, 0.0, 1440.0, 900.0);
        assert_eq!(
            rect(3000.0, 100.0, 1200.0, 800.0).fitted(&[display], MIN),
            None
        );
        assert_eq!(rect(0.0, 0.0, 1200.0, 800.0).fitted(&[], MIN), None);
    }

    #[test]
    fn nonsense_frames_are_dropped() {
        let display = rect(0.0, 0.0, 1440.0, 900.0);
        assert_eq!(
            rect(f32::NAN, 0.0, 100.0, 100.0).fitted(&[display], MIN),
            None
        );
        assert_eq!(rect(0.0, 0.0, 0.0, 100.0).fitted(&[display], MIN), None);
    }
}
