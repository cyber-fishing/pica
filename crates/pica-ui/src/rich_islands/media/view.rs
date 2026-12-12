//! Rune view builders for image, video, audio, and error media island cards.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::ops::Range;
use std::rc::Rc;

use pica_buffer::BufferOffset;
use pica_media::{MediaKind, fit_video};
use rune::{Color, El, KeyEvent, SurfaceFit, Tx, col, el, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Slider};

use crate::i18n::{tr, tr_fmt};
use crate::rich_islands::async_store::{island_error_shell, island_placeholder_shell};
use crate::theme::{WorkbenchTheme, focus_color};
use crate::ui_kit::button_base;

use super::detect::*;
use super::player::*;
use super::size_attr::*;
use super::*;

/// Stable Rune element key for one media embed destination of `document`.
#[must_use]
pub(crate) fn media_element_key(document: &str, destination: &str) -> String {
    let mut hasher = DefaultHasher::new();
    document.hash(&mut hasher);
    destination.hash(&mut hasher);
    format!("rich-media-{:016x}", hasher.finish())
}

/// Stable Rune element key for one mounted media embed instance in `document`,
/// disambiguating repeated embeds of the same destination by source byte offset.
#[must_use]
pub(crate) fn media_instance_element_key(document: &str, embed: &MediaEmbed) -> String {
    format!(
        "{}-n{}",
        media_element_key(document, &embed.destination),
        embed.node_range.start.get()
    )
}

pub(super) type MediaSimpleCb<S> = Rc<dyn Fn(&mut S, String, String, &mut Tx)>;
pub(super) type MediaSeekCb<S> = Rc<dyn Fn(&mut S, String, String, f32, bool, &mut Tx)>;
pub(super) type MediaVolumeCb<S> = Rc<dyn Fn(&mut S, String, String, f32, &mut Tx)>;
pub(super) type MediaKeyCb<S> = Rc<dyn Fn(&mut S, String, String, &KeyEvent, &mut Tx) -> bool>;
pub(crate) type MediaResizeCb<S> =
    Rc<dyn Fn(&mut S, Range<BufferOffset>, Option<ImageSizeSpec>, Option<f32>, &mut Tx)>;
pub(crate) type MediaRevealSourceCb<S> = Rc<dyn Fn(&mut S, BufferOffset, &mut Tx)>;

/// Host callbacks wired into [`media_island_view`].
pub(crate) struct MediaCallbacks<S: 'static> {
    /// Toggles Play/Pause for `(document, destination)`.
    pub on_toggle_play: MediaSimpleCb<S>,
    /// Seeks to normalized fraction `0.0..=1.0` (`done == true` on release/commit).
    pub on_seek: MediaSeekCb<S>,
    /// Toggles Mute/Unmute for `(document, destination)`.
    pub on_toggle_mute: MediaSimpleCb<S>,
    /// Sets linear volume `0.0..=1.0` for `(document, destination)`.
    pub on_volume: MediaVolumeCb<S>,
    /// Retries loading a failed image or player for `(document, destination)`.
    pub on_retry: MediaSimpleCb<S>,
    /// Routes keyboard events (`Space`, `M`, arrows, `Esc`) from a focused player.
    pub on_key: MediaKeyCb<S>,
    /// Interactive image resize callback `(node_range, committed_spec, live_drag_px)`
    /// (`None` in read-only Reading mode).
    pub on_resize_image: Option<MediaResizeCb<S>>,
    /// Reveals raw Markdown/HTML source at `BufferOffset` when clicking `✎` on an image.
    pub on_reveal_source: Option<MediaRevealSourceCb<S>>,
}

/// Renders one media embed (image preview, embedded audio/video player, loading card,
/// or error fallback with Retry).
#[cfg(test)]
#[must_use]
pub(crate) fn media_island_view<S: 'static>(
    document: &str,
    embed: &MediaEmbed,
    slot: Option<&MediaSlot>,
    theme: WorkbenchTheme,
    available_width: f32,
    callbacks: &MediaCallbacks<S>,
) -> El {
    media_island_view_interactive(
        document,
        embed,
        slot,
        theme,
        available_width,
        None,
        callbacks,
    )
}

/// Renders one media embed with optional live drag-resize preview width (`live_drag_width`).
#[allow(clippy::too_many_lines)]
#[must_use]
pub(crate) fn media_island_view_interactive<S: 'static>(
    document: &str,
    embed: &MediaEmbed,
    slot: Option<&MediaSlot>,
    theme: WorkbenchTheme,
    available_width: f32,
    live_drag_width: Option<f32>,
    callbacks: &MediaCallbacks<S>,
) -> El {
    let key = media_instance_element_key(document, embed);
    let display_name = if embed.alt.is_empty() {
        embed.destination.clone()
    } else {
        embed.alt.clone()
    };

    match slot {
        Some(MediaSlot::ImageReady { pixels, size, .. }) => {
            let max_w = available_width.clamp(160.0, IMAGE_BOX_POINTS);
            let (width, height) = if let Some(drag_w) = live_drag_width {
                scale_image_to_width(*size, drag_w.clamp(80.0, max_w))
            } else if let Some(spec) = embed.size_spec {
                let target_w = match spec {
                    ImageSizeSpec::Pixels(px) => px.clamp(64.0, max_w),
                    ImageSizeSpec::Percent(pct) => (max_w * (pct / 100.0)).clamp(64.0, max_w),
                };
                scale_image_to_width(*size, target_w)
            } else {
                fit_image_box(*size, max_w, IMAGE_MAX_HEIGHT_POINTS)
            };
            let show_caption =
                !embed.alt.trim().is_empty() && embed.alt.trim() != embed.destination;
            let mut framed = el()
                .key(format!("{key}-image"))
                .role("img")
                .label(format!("Image: {display_name}"))
                .help(tr("settings.image_resize_hint"))
                .w(width)
                .h(height)
                .radius(7.0)
                .clip_rounded(7.0)
                .border(
                    1.0,
                    if live_drag_width.is_some() {
                        theme.accent.alpha(0.75)
                    } else {
                        theme.rule.alpha(if theme.dark { 0.55 } else { 0.72 })
                    },
                )
                .pixels(pixels);

            let mut size_toolbar: Option<El> = None;
            if let Some(on_resize) = &callbacks.on_resize_image {
                let mut bar = row()
                    .key(format!("{key}-size-bar"))
                    .px(5.0)
                    .py(2.0)
                    .gap(2.0)
                    .items_center()
                    .radius(6.0)
                    .fill(theme.sunken.alpha(if theme.dark { 0.72 } else { 0.85 }))
                    .border(1.0, theme.rule.alpha(0.50));
                for pct in [25_u32, 50, 75, 100] {
                    let is_cur = matches!(
                        embed.size_spec,
                        Some(ImageSizeSpec::Percent(p)) if (p - pct as f32).abs() < 1.0
                    );
                    let cb = Rc::clone(on_resize);
                    let nr = embed.node_range.clone();
                    let label = format!("{pct}%");
                    bar = bar.child(
                        button_base(
                            format!("{key}-preset-{pct}"),
                            format!("Image width {label}"),
                            theme,
                        )
                        .h(19.0)
                        .px(6.0)
                        .center()
                        .radius(4.0)
                        .fill(if is_cur {
                            theme.accent.alpha(if theme.dark { 0.28 } else { 0.16 })
                        } else {
                            Color::TRANSPARENT
                        })
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            cb(
                                s,
                                nr.clone(),
                                Some(ImageSizeSpec::Percent(pct as f32)),
                                None,
                                tx,
                            );
                        })
                        .child(
                            text(label)
                                .font(theme.mono_xs)
                                .color(if is_cur { theme.ink } else { theme.muted })
                                .a11y_hidden(),
                        ),
                    );
                }
                if live_drag_width.is_some() {
                    let pct_est = ((width / max_w.max(1.0)) * 100.0).round() as u32;
                    bar = bar.child(
                        row().px(5.0).items_center().child(
                            text(format!("{width:.0}px · {pct_est}%"))
                                .font(theme.mono_xs)
                                .color(theme.accent)
                                .a11y_hidden(),
                        ),
                    );
                }
                if let Some(on_src) = &callbacks.on_reveal_source {
                    let cb_src = Rc::clone(on_src);
                    let src_off = embed.node_range.start;
                    bar = bar.child(
                        button_base(
                            format!("{key}-edit-src"),
                            "Edit image Markdown source",
                            theme,
                        )
                        .h(19.0)
                        .px(5.0)
                        .center()
                        .radius(4.0)
                        .on_press(move |s: &mut S, tx: &mut Tx| cb_src(s, src_off, tx))
                        .child(text("✎").font(theme.micro).color(theme.muted).a11y_hidden()),
                    );
                }
                size_toolbar = Some(bar);

                // Right-edge drag-resize handle (double-click resets to natural size).
                let cb_drag = Rc::clone(on_resize);
                let nr_drag = embed.node_range.clone();
                let orig_spec = embed.size_spec;
                let start_w = width;
                let grip_h = (height * 0.45).clamp(14.0, 28.0);
                let handle =
                    row()
                        .key(format!("{key}-resize-handle"))
                        .role("separator")
                        .label(tr("settings.image_resize_hint"))
                        .pin(None, Some(0.0), Some(0.0), Some(0.0))
                        .w(12.0)
                        .center()
                        .cursor(rune::Cursor::ResizeEw)
                        .hover(theme.accent.alpha(0.20))
                        .on_drag(move |s, drag, tx| match drag.phase {
                            rune::Phase::Down if drag.clicks >= 2 => {
                                cb_drag(s, nr_drag.clone(), None, None, tx);
                                tx.instant();
                            }
                            rune::Phase::Down => {
                                drag.data = start_w;
                            }
                            rune::Phase::Move => {
                                let next_w = (drag.data + drag.dx * 2.0).round().clamp(80.0, max_w);
                                cb_drag(s, nr_drag.clone(), None, Some(next_w), tx);
                                tx.instant();
                            }
                            rune::Phase::Up => {
                                if drag.cancelled() {
                                    cb_drag(s, nr_drag.clone(), orig_spec, None, tx);
                                } else {
                                    let final_w =
                                        (drag.data + drag.dx * 2.0).round().clamp(80.0, max_w);
                                    cb_drag(
                                        s,
                                        nr_drag.clone(),
                                        Some(ImageSizeSpec::Pixels(final_w)),
                                        None,
                                        tx,
                                    );
                                }
                                tx.instant();
                            }
                        })
                        .child(el().size(3.5, grip_h).radius(2.0).fill(
                            if live_drag_width.is_some() {
                                theme.accent
                            } else {
                                theme.ink.alpha(if theme.dark { 0.34 } else { 0.26 })
                            },
                        ));
                framed = framed.child(handle);
            }

            let mut figure = col()
                .key(key.clone())
                .w_full()
                .min_w(0.0)
                .py(4.0)
                .gap(5.0)
                .items_center()
                .child(framed);
            if let Some(toolbar) = size_toolbar {
                figure = figure.child(toolbar);
            }
            if show_caption {
                figure = figure.child(
                    text(embed.alt.trim().to_owned())
                        .key(format!("{key}-caption"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere()
                        .a11y_hidden(),
                );
            }
            figure
        }
        Some(MediaSlot::PlayerReady { player, .. }) => {
            if let Some(error) = player.failure() {
                return media_error_card(
                    &key,
                    document,
                    &embed.destination,
                    &display_name,
                    &error,
                    Some(player.kind),
                    theme,
                    callbacks,
                );
            }
            media_player_card(
                &key,
                document,
                &embed.destination,
                &display_name,
                player,
                theme,
                available_width,
                callbacks,
            )
        }
        Some(MediaSlot::Failed { message, kind, .. }) => media_error_card(
            &key,
            document,
            &embed.destination,
            &display_name,
            message,
            *kind,
            theme,
            callbacks,
        ),
        _ => island_placeholder_shell(
            Some(key.clone()),
            "img",
            format!("{} {display_name}", tr("media.loading")),
            6.0,
            theme,
        )
        .busy(true)
        .min_h(52.0)
        .center()
        .child(
            text(format!("{} {display_name}", tr("media.loading")))
                .key(format!("{key}-loading"))
                .font(theme.detail)
                .color(theme.muted)
                .a11y_hidden(),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn media_player_card<S: 'static>(
    key: &str,
    document: &str,
    destination: &str,
    name: &str,
    player: &EmbeddedPlayer,
    theme: WorkbenchTheme,
    available_width: f32,
    callbacks: &MediaCallbacks<S>,
) -> El {
    let kit = theme.kit();
    let is_video = player.kind == MediaKind::Video;
    let region_label = tr_fmt!(if is_video {
            "media.player_video"
        } else {
            "media.player_audio"
        }, name => name);

    let playing = player.is_playing();
    let muted = player.muted();
    let volume = player.volume();
    let progress = player.progress_fraction();
    let clock = player.clock_label();

    let doc_play = document.to_owned();
    let dest_play = destination.to_owned();
    let on_play = Rc::clone(&callbacks.on_toggle_play);
    let play_btn = Button::new(if playing {
        tr("media.pause")
    } else {
        tr("media.play")
    })
    .variant(ButtonVariant::Neutral)
    .control_size(ControlSize::Small)
    .shortcut("Space")
    .on_press(move |s: &mut S, tx: &mut Tx| {
        on_play(s, doc_play.clone(), dest_play.clone(), tx);
    })
    .build(&kit)
    .key(format!("{key}-play"));

    let doc_seek = document.to_owned();
    let dest_seek = destination.to_owned();
    let on_seek = Rc::clone(&callbacks.on_seek);
    let scrub_slider = Slider::new(format!("{key}-scrub"), progress)
        .range(0.0..=1.0)
        .knobless()
        .fill()
        .control_size(ControlSize::Small)
        .label(tr("media.progress"))
        .hide_label()
        .value_text(clock.clone())
        .on_change_tx(move |s: &mut S, value, done, tx: &mut Tx| {
            on_seek(s, doc_seek.clone(), dest_seek.clone(), value, done, tx);
        })
        .build(&kit);

    let doc_mute = document.to_owned();
    let dest_mute = destination.to_owned();
    let on_mute = Rc::clone(&callbacks.on_toggle_mute);
    let mute_btn = Button::new(if muted {
        tr("media.unmute")
    } else {
        tr("media.mute")
    })
    .variant(ButtonVariant::GhostMuted)
    .control_size(ControlSize::Small)
    .shortcut("M")
    .on_press(move |s: &mut S, tx: &mut Tx| {
        on_mute(s, doc_mute.clone(), dest_mute.clone(), tx);
    })
    .build(&kit)
    .key(format!("{key}-mute"));

    let doc_vol = document.to_owned();
    let dest_vol = destination.to_owned();
    let on_vol = Rc::clone(&callbacks.on_volume);
    let vol_pct = (volume * 100.0).round() as u32;
    let vol_slider = Slider::new(format!("{key}-volume"), volume)
        .range(0.0..=1.0)
        .step(0.05)
        .width(76.0)
        .control_size(ControlSize::Small)
        .label(tr("media.volume"))
        .hide_label()
        .value_text(format!("{vol_pct}%"))
        .on_change_tx(move |s: &mut S, value, _done, tx: &mut Tx| {
            on_vol(s, doc_vol.clone(), dest_vol.clone(), value, tx);
        })
        .build(&kit);

    let doc_key = document.to_owned();
    let dest_key = destination.to_owned();
    let on_key = Rc::clone(&callbacks.on_key);

    let mut card = col()
        .key(key.to_owned())
        .role("region")
        .label(region_label)
        .focusable(true)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .w_full()
        .fill(theme.raised)
        .border(1.0, theme.rule)
        .radius(8.0)
        .on_key(move |s: &mut S, event: &KeyEvent, tx: &mut Tx| {
            on_key(s, doc_key.clone(), dest_key.clone(), event, tx)
        });

    if let Some(video_player) = player.video_player() {
        let (vw, vh) = fit_video(
            player.natural_size(),
            available_width.max(240.0),
            MAX_VIDEO_HEIGHT,
        );
        card = card.child(
            row()
                .key(format!("{key}-video-frame"))
                .w_full()
                .justify_center()
                .fill(Color::BLACK)
                .radius(6.0)
                .child(
                    el().key(format!("{key}-surface"))
                        .w(vw)
                        .h(vh)
                        .video(video_player, SurfaceFit::Fit),
                ),
        );
    }

    let kind_badge = Badge::new(if is_video { "Video" } else { "Audio" })
        .variant(BadgeVariant::Subtle)
        .mono()
        .build(&kit);

    let clock_font = theme.mono_sm;
    let controls = row()
        .key(format!("{key}-controls"))
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .items_center()
        .child(play_btn)
        .child(text(clock).font(clock_font).color(theme.muted))
        .child(el().grow(1.0).min_w(64.0).child(scrub_slider))
        .child(mute_btn)
        .child(vol_slider);

    let title_bar = row()
        .key(format!("{key}-title"))
        .w_full()
        .px(10.0)
        .pt(8.0)
        .gap(8.0)
        .items_center()
        .child(kind_badge)
        .child(
            text(name)
                .font(theme.ui)
                .color(theme.ink)
                .truncate()
                .shrink(),
        )
        .child(spacer())
        .child(if player.is_loading() {
            text(tr("media.loading"))
                .font(theme.detail)
                .color(theme.muted)
        } else {
            el()
        });

    card.child(title_bar).child(controls)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn media_error_card<S: 'static>(
    key: &str,
    document: &str,
    destination: &str,
    name: &str,
    message: &str,
    kind: Option<MediaKind>,
    theme: WorkbenchTheme,
    callbacks: &MediaCallbacks<S>,
) -> El {
    let kit = theme.kit();
    let badge_text = match kind {
        Some(MediaKind::Video) => "Video",
        Some(MediaKind::Audio) => "Audio",
        Some(MediaKind::Image) | None => "Media",
    };
    let doc_retry = document.to_owned();
    let dest_retry = destination.to_owned();
    let on_retry = Rc::clone(&callbacks.on_retry);
    let retry_btn = Button::new(tr("media.retry"))
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            on_retry(s, doc_retry.clone(), dest_retry.clone(), tx);
        })
        .build(&kit)
        .key(format!("{key}-retry"));

    island_error_shell(
        Some(key.to_owned()),
        format!("Media unavailable: {name}"),
        theme.error.alpha(0.4),
        6.0,
        12.0,
        10.0,
        theme,
    )
    .help(message.to_owned())
    .child(
        row()
            .key(format!("{key}-error-header"))
            .w_full()
            .gap(8.0)
            .items_center()
            .child(
                Badge::new(badge_text)
                    .variant(BadgeVariant::Danger)
                    .mono()
                    .build(&kit),
            )
            .child(
                text(name)
                    .font(theme.ui)
                    .color(theme.ink)
                    .truncate()
                    .shrink(),
            )
            .child(spacer())
            .child(retry_btn),
    )
    .child(
        text(message)
            .key(format!("{key}-error-message"))
            .font(theme.detail)
            .color(theme.muted)
            .wrap_anywhere(),
    )
}

pub(super) fn fit_image_box(size: [u32; 2], max_width: f32, max_height: f32) -> (f32, f32) {
    let w = size[0] as f32;
    let h = size[1] as f32;
    if w <= 0.0 || h <= 0.0 {
        return (max_width, (max_width * 0.5625).min(max_height));
    }
    let scale = (max_width / w).min(max_height / h).min(1.0);
    (w * scale, h * scale)
}

pub(super) fn scale_image_to_width(size: [u32; 2], target_width: f32) -> (f32, f32) {
    let w = size[0] as f32;
    let h = size[1] as f32;
    let max_h = IMAGE_MAX_HEIGHT_POINTS * 1.6;
    if w <= 0.0 || h <= 0.0 {
        return (target_width, (target_width * 0.5625).min(max_h));
    }
    let scale = (target_width / w).min(max_h / h);
    ((w * scale).max(24.0), (h * scale).max(24.0))
}
