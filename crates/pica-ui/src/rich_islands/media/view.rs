//! Rune view builders for image, video, audio, and error media island cards.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::ops::Range;
use std::rc::Rc;

use pica_buffer::BufferOffset;
use pica_media::{MediaKind, fit_video};
use rune::{Color, El, KeyEvent, SurfaceFit, Tx, col, el, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Slider};

use crate::i18n::{tr, tr_fmt};
use crate::rich_islands::async_store::island_error_shell;
use crate::theme::{WorkbenchTheme, focus_color};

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
/// disambiguating repeated embeds by `(block_index, offset_within_leaf)` rather
/// than volatile absolute document byte offsets so typing above an image never
/// tears down and remounts its GPU surface.
#[must_use]
pub(crate) fn media_instance_element_key(document: &str, embed: &MediaEmbed) -> String {
    let rel = embed
        .node_range
        .start
        .get()
        .saturating_sub(embed.range.start.get());
    format!(
        "{}-b{}-o{}",
        media_element_key(document, &embed.destination),
        embed.block_index,
        rel
    )
}

pub(super) type MediaSimpleCb<S> = Rc<dyn Fn(&mut S, String, String, &mut Tx)>;
pub(super) type MediaSeekCb<S> = Rc<dyn Fn(&mut S, String, String, f32, bool, &mut Tx)>;
pub(super) type MediaVolumeCb<S> = Rc<dyn Fn(&mut S, String, String, f32, &mut Tx)>;
pub(super) type MediaKeyCb<S> = Rc<dyn Fn(&mut S, String, String, &KeyEvent, &mut Tx) -> bool>;
pub(crate) type MediaResizeCb<S> =
    Rc<dyn Fn(&mut S, Range<BufferOffset>, Option<ImageSizeSpec>, Option<f32>, &mut Tx)>;
pub(crate) type MediaSelectImageCb<S> = Rc<dyn Fn(&mut S, Range<BufferOffset>, &mut Tx)>;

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
    /// Selects the exact embed for inspection without opening a toolbar in the note.
    pub on_select_image: Option<MediaSelectImageCb<S>>,
    /// Opens the original local media file in the standalone resource viewer (#545).
    pub on_open_original: Option<MediaSimpleCb<S>>,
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
#[cfg(test)]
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
    media_island_view_scoped(
        "",
        document,
        embed,
        slot,
        None,
        theme,
        available_width,
        live_drag_width,
        callbacks,
    )
}

/// Renders one media embed scoped to a split pane prefix (`""` or `"pane-N-"`, #549).
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
#[must_use]
pub(crate) fn media_island_view_scoped<S: 'static>(
    key_prefix: &str,
    document: &str,
    embed: &MediaEmbed,
    slot: Option<&MediaSlot>,
    cached_size: Option<[u32; 2]>,
    theme: WorkbenchTheme,
    available_width: f32,
    live_drag_width: Option<f32>,
    callbacks: &MediaCallbacks<S>,
) -> El {
    let key = format!(
        "{key_prefix}{}",
        media_instance_element_key(document, embed)
    );
    let display_name = if embed.alt.is_empty() {
        embed.destination.clone()
    } else {
        embed.alt.clone()
    };

    match slot {
        Some(MediaSlot::ImageReady {
            pixels,
            size,
            static_fallback,
            ..
        }) => {
            let max_w = available_width.clamp(160.0, IMAGE_BOX_POINTS);
            let (width, height) = resolve_image_layout_box(
                Some(*size),
                embed.size_spec,
                available_width,
                live_drag_width,
            );
            let show_caption =
                !embed.alt.trim().is_empty() && embed.alt.trim() != embed.destination;
            let mut framed = el()
                .key(format!("{key}-image"))
                .motion(rune::Spring::NONE)
                .role("img")
                .label(format!("Image: {display_name}"))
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

            if let Some(select) = &callbacks.on_select_image {
                let select = Rc::clone(select);
                let range = embed.node_range.clone();
                framed = framed
                    .role("button")
                    .focusable(true)
                    .preserve_focus_on_press(true)
                    .help(tr("settings.image_resize_hint"))
                    .cursor(rune::Cursor::Pointer)
                    .on_press(move |s: &mut S, tx: &mut Tx| select(s, range.clone(), tx));
            }
            if let Some(on_resize) = &callbacks.on_resize_image {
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
                                drag.data = f32::NAN;
                                cb_drag(s, nr_drag.clone(), None, None, tx);
                                tx.instant();
                            }
                            rune::Phase::Down => {
                                drag.data = start_w;
                            }
                            rune::Phase::Move => {
                                if drag.clicks >= 2 || !drag.data.is_finite() {
                                    tx.live_only();
                                    return;
                                }
                                let next_w = (drag.data + drag.dx * 2.0).round().clamp(80.0, max_w);
                                cb_drag(s, nr_drag.clone(), None, Some(next_w), tx);
                                tx.instant();
                            }
                            rune::Phase::Up => {
                                if drag.clicks >= 2 || !drag.data.is_finite() {
                                    tx.live_only();
                                    return;
                                }
                                if drag.cancelled() {
                                    let _ = orig_spec;
                                    cb_drag(s, nr_drag.clone(), None, Some(0.0), tx);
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
                .motion(rune::Spring::NONE)
                .w_full()
                .min_w(0.0)
                .py(4.0)
                .gap(5.0)
                .items_center()
                .child(framed);
            if *static_fallback {
                let kit = theme.kit();
                let mut notice = row()
                    .key(format!("{key}-static-fallback"))
                    .gap(8.0)
                    .items_center()
                    .child(text("GIF").font(theme.mono_xs).color(theme.muted))
                    .child(
                        text(tr("media.static_fallback_hint"))
                            .font(theme.detail)
                            .color(theme.muted),
                    );
                if let Some(on_open) = &callbacks.on_open_original {
                    let doc_open = document.to_owned();
                    let dest_open = embed.destination.clone();
                    let cb_open = Rc::clone(on_open);
                    let open_btn = Button::new(tr("media.open_original"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            cb_open(s, doc_open.clone(), dest_open.clone(), tx);
                        })
                        .build(&kit)
                        .key(format!("{key}-open-original"));
                    notice = notice.child(open_btn);
                }
                figure = figure.child(notice);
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
        other => {
            let known_size = match other {
                Some(MediaSlot::Pending { known_size, .. }) => *known_size,
                _ => None,
            }
            .or(cached_size)
            .or(embed.intrinsic_hint);
            let (width, height) = resolve_image_layout_box(
                known_size,
                embed.size_spec,
                available_width,
                live_drag_width,
            );
            let show_caption =
                !embed.alt.trim().is_empty() && embed.alt.trim() != embed.destination;
            let mut frame = el()
                .key(format!("{key}-skeleton"))
                .motion(rune::Spring::NONE)
                .role("img")
                .label(format!("{} {display_name}", tr("media.loading")))
                .busy(true)
                .w(width)
                .h(height)
                .radius(6.0)
                .clip_rounded(6.0)
                .fill(theme.sunken)
                .center();
            if width >= 110.0 && height >= 44.0 {
                let mut skeleton_inner = col()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(4.0)
                    .px(12.0)
                    .child(
                        text(format!("{} {display_name}", tr("media.loading")))
                            .key(format!("{key}-loading"))
                            .w_full()
                            .min_w(0.0)
                            .font(theme.detail)
                            .color(theme.muted)
                            .truncate()
                            .a11y_hidden(),
                    );
                if height >= 64.0
                    && let Some([nw, nh]) = known_size
                {
                    skeleton_inner = skeleton_inner.child(
                        text(format!("{nw} × {nh}"))
                            .w_full()
                            .min_w(0.0)
                            .font(theme.mono_xs)
                            .color(theme.muted.alpha(0.68))
                            .truncate()
                            .a11y_hidden(),
                    );
                }
                frame = frame.child(skeleton_inner);
            }
            let mut figure = col()
                .key(key)
                .motion(rune::Spring::NONE)
                .w_full()
                .min_w(0.0)
                .py(4.0)
                .gap(5.0)
                .items_center()
                .child(frame);
            if show_caption {
                figure = figure.child(
                    text(embed.alt.trim().to_owned())
                        .key(format!(
                            "{key_prefix}{}-caption",
                            media_instance_element_key(document, embed)
                        ))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere()
                        .a11y_hidden(),
                );
            }
            figure
        }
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
        .fill(theme.sunken)
        .radius(6.0)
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

    let kind_badge = text(if is_video { "Video" } else { "Audio" })
        .font(theme.mono_xs)
        .color(theme.muted);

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

    let mut header = row()
        .key(format!("{key}-error-header"))
        .w_full()
        .gap(8.0)
        .items_center()
        .child(text(badge_text).font(theme.mono_xs).color(theme.error))
        .child(
            text(name)
                .font(theme.ui)
                .color(theme.ink)
                .truncate()
                .shrink(),
        )
        .child(spacer());
    if kind == Some(MediaKind::Image)
        && local_destination(destination).is_some()
        && let Some(on_open) = &callbacks.on_open_original
    {
        let doc_open = document.to_owned();
        let dest_open = destination.to_owned();
        let cb_open = Rc::clone(on_open);
        header = header.child(
            Button::new(tr("media.open_original"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    cb_open(s, doc_open.clone(), dest_open.clone(), tx);
                })
                .build(&kit)
                .key(format!("{key}-open-original")),
        );
    }
    header = header.child(retry_btn);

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
    .child(header)
    .child(
        text(message)
            .key(format!("{key}-error-message"))
            .font(theme.detail)
            .color(theme.muted)
            .wrap_anywhere(),
    )
}
