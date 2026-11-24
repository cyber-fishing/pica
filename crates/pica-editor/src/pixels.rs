//! A logical-pixel length.

use std::ops::{Add, AddAssign, Sub};

/// A length in logical pixels.
///
/// The headless editor core measures vertical layout in this type so it never
/// needs a UI framework's own pixel type.
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
pub struct Pixels(f32);

impl Pixels {
    /// A zero length.
    pub const ZERO: Self = Self(0.0);

    /// Wraps a length in logical pixels.
    #[must_use]
    pub const fn new(value: f32) -> Self {
        Self(value)
    }

    /// Returns the length in logical pixels.
    #[must_use]
    pub const fn get(self) -> f32 {
        self.0
    }
}

impl Add for Pixels {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self(self.0 + other.0)
    }
}

impl Sub for Pixels {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self(self.0 - other.0)
    }
}

impl AddAssign for Pixels {
    fn add_assign(&mut self, other: Self) {
        self.0 += other.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_and_ordering() {
        let mut length = Pixels::new(3.0) + Pixels::new(4.5) - Pixels::new(1.5);
        length += Pixels::new(1.0);
        assert_eq!(length.get(), 7.0);
        assert!(Pixels::ZERO < length);
        assert_eq!(Pixels::default(), Pixels::ZERO);
    }
}
