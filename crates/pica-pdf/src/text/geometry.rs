//! Page-space rectangles and the reading frame of a line of text.
//!
//! Page space is in PDF points with the origin at the top left and `y`
//! growing downwards, matching [`crate::PageInfo`]. A line of text may run in
//! any of four directions (rotated pages, rotated text); its [`Frame`] maps
//! page space to a frame where reading runs along increasing `u` and
//! successive lines advance along increasing `v`.

/// An axis-aligned rectangle in page space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextRect {
    /// Left edge.
    pub x0: f32,
    /// Top edge.
    pub y0: f32,
    /// Right edge.
    pub x1: f32,
    /// Bottom edge.
    pub y1: f32,
}

impl TextRect {
    /// The smallest rectangle containing both.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    /// Width.
    #[must_use]
    pub fn width(self) -> f32 {
        self.x1 - self.x0
    }

    /// Height.
    #[must_use]
    pub fn height(self) -> f32 {
        self.y1 - self.y0
    }

    pub(crate) fn is_finite(self) -> bool {
        [self.x0, self.y0, self.x1, self.y1]
            .iter()
            .all(|value| value.is_finite())
    }
}

/// A rectangle in a line's reading frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct UvRect {
    pub(crate) u0: f32,
    pub(crate) u1: f32,
    pub(crate) v0: f32,
    pub(crate) v1: f32,
}

impl UvRect {
    pub(crate) fn union(self, other: Self) -> Self {
        Self {
            u0: self.u0.min(other.u0),
            u1: self.u1.max(other.u1),
            v0: self.v0.min(other.v0),
            v1: self.v1.max(other.v1),
        }
    }

    pub(crate) fn height(self) -> f32 {
        self.v1 - self.v0
    }
}

/// The direction a line of text reads in, as seen on the page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Frame {
    /// Left to right: the upright case.
    #[default]
    Right,
    /// Top to bottom, as on a page rotated clockwise by 90 degrees.
    Down,
    /// Right to left, upside down.
    Left,
    /// Bottom to top.
    Up,
}

impl Frame {
    /// The frame of text whose x axis points along `(a, b)` in page space.
    pub(crate) fn of_direction(a: f64, b: f64) -> Self {
        if a.abs() >= b.abs() {
            if a >= 0.0 { Self::Right } else { Self::Left }
        } else if b > 0.0 {
            Self::Down
        } else {
            Self::Up
        }
    }

    pub(crate) fn point(self, (x, y): (f32, f32)) -> (f32, f32) {
        match self {
            Self::Right => (x, y),
            Self::Down => (y, -x),
            Self::Left => (-x, -y),
            Self::Up => (-y, x),
        }
    }

    fn inverse(self, (u, v): (f32, f32)) -> (f32, f32) {
        match self {
            Self::Right => (u, v),
            Self::Down => (-v, u),
            Self::Left => (-u, -v),
            Self::Up => (v, -u),
        }
    }

    pub(crate) fn to_uv(self, rect: TextRect) -> UvRect {
        let a = self.point((rect.x0, rect.y0));
        let b = self.point((rect.x1, rect.y1));
        UvRect {
            u0: a.0.min(b.0),
            u1: a.0.max(b.0),
            v0: a.1.min(b.1),
            v1: a.1.max(b.1),
        }
    }

    pub(crate) fn to_page(self, rect: UvRect) -> TextRect {
        let a = self.inverse((rect.u0, rect.v0));
        let b = self.inverse((rect.u1, rect.v1));
        TextRect {
            x0: a.0.min(b.0),
            y0: a.1.min(b.1),
            x1: a.0.max(b.0),
            y1: a.1.max(b.1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_frame_round_trips_and_reads_forward() {
        let rect = TextRect {
            x0: 10.0,
            y0: 20.0,
            x1: 30.0,
            y1: 26.0,
        };
        for frame in [Frame::Right, Frame::Down, Frame::Left, Frame::Up] {
            let uv = frame.to_uv(rect);
            assert!(uv.u0 < uv.u1 && uv.v0 < uv.v1);
            assert_eq!(frame.to_page(uv), rect);
        }
    }

    #[test]
    fn directions_map_to_frames() {
        assert_eq!(Frame::of_direction(1.0, 0.0), Frame::Right);
        assert_eq!(Frame::of_direction(-1.0, 0.1), Frame::Left);
        assert_eq!(Frame::of_direction(0.0, 1.0), Frame::Down);
        assert_eq!(Frame::of_direction(0.1, -1.0), Frame::Up);
    }
}
