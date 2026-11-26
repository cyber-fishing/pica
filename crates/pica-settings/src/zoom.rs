use crate::{FONT_SIZE_DEFAULT, FONT_SIZE_MAX, FONT_SIZE_MIN};

/// One editor zoom command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomStep {
    /// Zoom in by one pixel.
    In,
    /// Zoom out by one pixel.
    Out,
    /// Back to the default size.
    Reset,
}

/// The font size after `step`, always a whole number of pixels inside
/// [`FONT_SIZE_MIN`]..=[`FONT_SIZE_MAX`]. A size set in the settings page
/// with a fractional part snaps to the next whole pixel in the step direction.
#[must_use]
pub fn zoomed_font_size(current: f32, step: ZoomStep) -> f32 {
    let next = match step {
        ZoomStep::In => current.floor() + 1.0,
        ZoomStep::Out => current.ceil() - 1.0,
        ZoomStep::Reset => FONT_SIZE_DEFAULT,
    };
    next.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_move_one_pixel() {
        assert_eq!(zoomed_font_size(16.0, ZoomStep::In), 17.0);
        assert_eq!(zoomed_font_size(16.0, ZoomStep::Out), 15.0);
    }

    #[test]
    fn fractional_sizes_snap_in_the_step_direction() {
        assert_eq!(zoomed_font_size(16.5, ZoomStep::In), 17.0);
        assert_eq!(zoomed_font_size(16.5, ZoomStep::Out), 16.0);
    }

    #[test]
    fn the_range_is_never_left() {
        assert_eq!(zoomed_font_size(FONT_SIZE_MAX, ZoomStep::In), FONT_SIZE_MAX);
        assert_eq!(
            zoomed_font_size(FONT_SIZE_MIN, ZoomStep::Out),
            FONT_SIZE_MIN
        );
    }

    #[test]
    fn reset_returns_to_the_default() {
        assert_eq!(zoomed_font_size(30.0, ZoomStep::Reset), FONT_SIZE_DEFAULT);
    }
}
