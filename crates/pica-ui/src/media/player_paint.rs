//! Painting player islands. Everything here only draws what prepaint already
//! gathered: no file, backend or decoder is touched, and a frame the backend
//! has not delivered yet is simply not drawn.

use gpui::{
    App, BorderStyle, Bounds, Hsla, PathBuilder, Pixels, Point, SharedString, TextAlign, Window,
    fill, point, px, quad, size, transparent_black,
};
#[cfg(target_os = "macos")]
use pica_media::FramePixels;
use pica_media::{MediaKind, PlaybackState, PlayerSnapshot, VideoFrame, format_clock, fraction_of};

use super::scrub::Slider;
use super::store::MediaKey;
use super::{Controls, PlayerView, ViewState};
use crate::canvas::Rect;
use crate::i18n::tr;
use crate::theme::Theme;

/// One visible player, ready to paint, in canvas coordinates.
pub(crate) struct PlayerPaint {
    /// The island's rectangle.
    pub rect: Rect,
    /// The embedded file, which names its newest video frame.
    pub key: MediaKey,
    /// What the player shows.
    pub view: PlayerView,
    /// The slider that is hovered or being dragged, drawn with a thumb.
    pub hot: Option<Slider>,
    /// Whether keyboard commands currently go to this player.
    pub focused: bool,
}

const TEXT_SIZE: f32 = 12.0;
const TRACK_HEIGHT: f32 = 4.0;
const HOT_TRACK_HEIGHT: f32 = 6.0;
const THUMB_SIZE: f32 = 14.0;

/// Paints `player` with its top-left at `origin`.
pub(crate) fn paint_player(
    player: &PlayerPaint,
    frame: Option<&VideoFrame>,
    origin: Point<Pixels>,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let rect = player.rect;
    let radius = px(theme.corner_radius);
    let bounds = at(
        origin,
        rect,
        Rect {
            x: 0.0,
            y: 0.0,
            w: rect.w,
            h: rect.h,
        },
    );
    let border = if player.focused {
        theme.link
    } else {
        theme.rule
    };
    window.paint_quad(quad(
        bounds,
        radius,
        theme.code_background,
        if player.focused { 2.0 } else { 1.0 },
        border,
        BorderStyle::Solid,
    ));
    match &player.view.state {
        ViewState::Loading => status(&tr("media.loading"), bounds, theme, window, cx),
        ViewState::Failed(placeholder) => {
            status(&tr(placeholder.key()), bounds, theme, window, cx);
        }
        ViewState::Ready(snapshot) => {
            let controls = Controls::new(player.view.kind, rect.w, rect.h);
            if player.view.kind == MediaKind::Video {
                paint_picture(player, frame, &controls, origin, window);
            }
            paint_controls(player, &controls, snapshot, origin, theme, window, cx);
        }
    }
}

/// `inner` (island coordinates) as window bounds for an island at `rect`.
fn at(origin: Point<Pixels>, rect: Rect, inner: Rect) -> Bounds<Pixels> {
    Bounds::new(
        point(
            origin.x + px(rect.x + inner.x),
            origin.y + px(rect.y + inner.y),
        ),
        size(px(inner.w), px(inner.h)),
    )
}

fn status(text: &str, bounds: Bounds<Pixels>, theme: &Theme, window: &mut Window, cx: &mut App) {
    let line = label(text, theme.text_muted, theme, window);
    let at = point(
        bounds.origin.x + (bounds.size.width - line.width) / 2.0,
        bounds.origin.y + (bounds.size.height - px(TEXT_SIZE * theme.line_height_ratio)) / 2.0,
    );
    line.paint(
        at,
        px(TEXT_SIZE * theme.line_height_ratio),
        TextAlign::Left,
        None,
        window,
        cx,
    )
    .ok();
}

fn label(text: &str, color: Hsla, theme: &Theme, window: &Window) -> gpui::ShapedLine {
    let run = gpui::TextRun {
        len: text.len(),
        font: gpui::font(theme.ui_font.clone()),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(
        SharedString::from(text.to_owned()),
        px(TEXT_SIZE),
        &[run],
        None,
    )
}

/// The newest frame, fitted inside the area above the bar.
fn paint_picture(
    player: &PlayerPaint,
    frame: Option<&VideoFrame>,
    controls: &Controls,
    origin: Point<Pixels>,
    window: &mut Window,
) {
    let Some(frame) = frame else {
        return;
    };
    if frame.width == 0 || frame.height == 0 {
        return;
    }
    let area = controls.picture;
    let scale = (area.w / frame.width as f32).min(area.h / frame.height as f32);
    let (w, h) = (frame.width as f32 * scale, frame.height as f32 * scale);
    let target = Rect {
        x: area.x + (area.w - w) / 2.0,
        y: area.y + (area.h - h) / 2.0,
        w,
        h,
    };
    let bounds = at(origin, player.rect, target);
    #[cfg(target_os = "macos")]
    {
        let FramePixels::CoreVideo(buffer) = &frame.pixels;
        window.paint_surface(bounds, buffer.clone());
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (bounds, &frame.pixels, window);
}

fn paint_controls(
    player: &PlayerPaint,
    controls: &Controls,
    snapshot: &PlayerSnapshot,
    origin: Point<Pixels>,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let (rect, hot) = (player.rect, player.hot);
    let on_video = controls.picture.h > 0.0;
    if on_video {
        window.paint_quad(fill(
            at(origin, rect, controls.bar),
            theme.code_background.opacity(0.85),
        ));
    }
    let ink = theme.text;
    let playing = snapshot.state == PlaybackState::Playing;
    paint_play(at(origin, rect, controls.play), playing, ink, window);

    track(
        at(origin, rect, controls.progress),
        fraction_of(snapshot.position, snapshot.duration),
        hot == Some(Slider::Progress),
        theme,
        window,
    );
    let clock = format!(
        "{} / {}",
        format_clock(snapshot.position),
        snapshot
            .duration
            .map_or_else(|| "--:--".to_owned(), format_clock)
    );
    let line = label(&clock, theme.text_muted, theme, window);
    let area = at(origin, rect, controls.time);
    let height = px(TEXT_SIZE * theme.line_height_ratio);
    line.paint(
        point(
            area.origin.x + (area.size.width - line.width).max(px(0.0)),
            area.origin.y + (area.size.height - height) / 2.0,
        ),
        height,
        TextAlign::Left,
        None,
        window,
        cx,
    )
    .ok();

    let silent = snapshot.muted || snapshot.volume <= 0.0;
    if let Some(mute) = controls.mute {
        paint_speaker(
            at(origin, rect, mute),
            if silent { theme.text_muted } else { ink },
            window,
        );
    }
    if let Some(volume) = controls.volume {
        track(
            at(origin, rect, volume),
            if silent { 0.0 } else { snapshot.volume },
            hot == Some(Slider::Volume),
            theme,
            window,
        );
    }
}

/// A thin track with a filled part, centred in its hit area. A hovered or
/// dragged track is thicker and shows a round thumb at its fill end.
fn track(area: Bounds<Pixels>, fraction: f32, hot: bool, theme: &Theme, window: &mut Window) {
    let thickness = if hot { HOT_TRACK_HEIGHT } else { TRACK_HEIGHT };
    let y = area.origin.y + (area.size.height - px(thickness)) / 2.0;
    let radius = px(thickness / 2.0);
    let whole = Bounds::new(
        point(area.origin.x, y),
        size(area.size.width, px(thickness)),
    );
    window.paint_quad(quad(
        whole,
        radius,
        theme.rule,
        0.0,
        transparent_black(),
        BorderStyle::default(),
    ));
    let filled_width = area.size.width * fraction.clamp(0.0, 1.0);
    let filled = Bounds::new(whole.origin, size(filled_width, px(thickness)));
    window.paint_quad(quad(
        filled,
        radius,
        theme.link,
        0.0,
        transparent_black(),
        BorderStyle::default(),
    ));
    if hot {
        let thumb = Bounds::new(
            point(
                whole.origin.x + filled_width - px(THUMB_SIZE / 2.0),
                area.origin.y + (area.size.height - px(THUMB_SIZE)) / 2.0,
            ),
            size(px(THUMB_SIZE), px(THUMB_SIZE)),
        );
        window.paint_quad(quad(
            thumb,
            px(THUMB_SIZE / 2.0),
            theme.link,
            0.0,
            transparent_black(),
            BorderStyle::default(),
        ));
    }
}

fn paint_play(button: Bounds<Pixels>, playing: bool, color: Hsla, window: &mut Window) {
    let (x, y) = (button.origin.x, button.origin.y);
    let side = button.size.width;
    if playing {
        let bar = side * 0.22;
        for offset in [0.28, 0.54] {
            let bounds = Bounds::new(
                point(x + side * offset, y + side * 0.25),
                size(bar, side * 0.5),
            );
            window.paint_quad(fill(bounds, color));
        }
    } else {
        let mut path = PathBuilder::fill();
        path.move_to(point(x + side * 0.32, y + side * 0.24));
        path.line_to(point(x + side * 0.32, y + side * 0.76));
        path.line_to(point(x + side * 0.76, y + side * 0.5));
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }
}

fn paint_speaker(button: Bounds<Pixels>, color: Hsla, window: &mut Window) {
    let (x, y) = (button.origin.x, button.origin.y);
    let side = button.size.width;
    window.paint_quad(fill(
        Bounds::new(
            point(x + side * 0.24, y + side * 0.38),
            size(side * 0.16, side * 0.24),
        ),
        color,
    ));
    let mut cone = PathBuilder::fill();
    cone.move_to(point(x + side * 0.40, y + side * 0.38));
    cone.line_to(point(x + side * 0.62, y + side * 0.24));
    cone.line_to(point(x + side * 0.62, y + side * 0.76));
    cone.line_to(point(x + side * 0.40, y + side * 0.62));
    cone.close();
    if let Ok(path) = cone.build() {
        window.paint_path(path, color);
    }
}
