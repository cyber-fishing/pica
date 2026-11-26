//! Where the workbench window opens: the frame it had when it last closed,
//! fitted onto the screens that exist now, or a centred 1200 x 800 window.

use gpui::{App, Bounds, Pixels, Window, WindowBounds, point, px, size};
use pica_settings::{Rect, WindowFrame, WindowMode};

use super::app_state;

/// The default window size.
const DEFAULT_SIZE: (f32, f32) = (1200.0, 800.0);

/// The smallest the window may be resized to, also the floor for a
/// restored frame.
pub(super) const MIN_SIZE: (f32, f32) = (720.0, 480.0);

/// The bounds to open the window with.
pub(super) fn initial_bounds(cx: &App) -> WindowBounds {
    let displays: Vec<Rect> = cx
        .displays()
        .iter()
        .map(|display| rect_of(display.bounds()))
        .collect();
    match fitted(app_state::window_frame(cx), &displays) {
        Some(frame) => window_bounds(frame),
        None => WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1)),
            cx,
        )),
    }
}

/// The frame `window` has now, for the next launch.
pub(super) fn current_frame(window: &Window) -> WindowFrame {
    let (bounds, mode) = match window.window_bounds() {
        WindowBounds::Windowed(bounds) => (bounds, WindowMode::Windowed),
        WindowBounds::Maximized(bounds) => (bounds, WindowMode::Maximized),
        WindowBounds::Fullscreen(bounds) => (bounds, WindowMode::Fullscreen),
    };
    WindowFrame {
        rect: rect_of(bounds),
        mode,
    }
}

fn fitted(frame: Option<WindowFrame>, displays: &[Rect]) -> Option<WindowFrame> {
    let frame = frame?;
    Some(WindowFrame {
        rect: frame.rect.fitted(displays, MIN_SIZE)?,
        mode: frame.mode,
    })
}

fn rect_of(bounds: Bounds<Pixels>) -> Rect {
    Rect {
        x: bounds.origin.x.into(),
        y: bounds.origin.y.into(),
        width: bounds.size.width.into(),
        height: bounds.size.height.into(),
    }
}

fn window_bounds(frame: WindowFrame) -> WindowBounds {
    let bounds = Bounds {
        origin: point(px(frame.rect.x), px(frame.rect.y)),
        size: size(px(frame.rect.width), px(frame.rect.height)),
    };
    match frame.mode {
        WindowMode::Windowed => WindowBounds::Windowed(bounds),
        WindowMode::Maximized => WindowBounds::Maximized(bounds),
        WindowMode::Fullscreen => WindowBounds::Fullscreen(bounds),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 1440.0,
        height: 900.0,
    };

    fn frame(x: f32, mode: WindowMode) -> WindowFrame {
        WindowFrame {
            rect: Rect {
                x,
                y: 50.0,
                width: 1000.0,
                height: 700.0,
            },
            mode,
        }
    }

    #[test]
    fn no_frame_means_the_default_placement() {
        assert_eq!(fitted(None, &[SCREEN]), None);
    }

    #[test]
    fn a_frame_on_a_missing_screen_means_the_default_placement() {
        assert_eq!(
            fitted(Some(frame(5000.0, WindowMode::Windowed)), &[SCREEN]),
            None
        );
    }

    #[test]
    fn a_partly_offscreen_frame_is_pulled_in_and_keeps_its_mode() {
        let fitted = fitted(Some(frame(1200.0, WindowMode::Maximized)), &[SCREEN])
            .expect("overlaps the screen");
        assert_eq!(fitted.rect.x, 440.0);
        assert_eq!(fitted.mode, WindowMode::Maximized);
    }

    #[test]
    fn frames_convert_to_gpui_bounds_in_every_mode() {
        for (mode, expect_windowed) in [
            (WindowMode::Windowed, true),
            (WindowMode::Maximized, false),
            (WindowMode::Fullscreen, false),
        ] {
            let bounds = window_bounds(frame(10.0, mode));
            assert_eq!(matches!(bounds, WindowBounds::Windowed(_)), expect_windowed);
            assert_eq!(rect_of(bounds.get_bounds()), frame(10.0, mode).rect);
        }
    }
}
