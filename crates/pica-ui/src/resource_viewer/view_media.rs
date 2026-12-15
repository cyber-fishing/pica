use std::rc::Rc;

use pica_media::{Container, format_clock};
use rune::{Cursor, El, SurfaceFit, Tx, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit,
    Slider, glyphs,
};

use crate::i18n::{tr, tr_fmt};
use crate::theme::{WorkbenchTheme, frosted_surface};

use super::loading::secs_to_duration;
use super::state::ResourceTabState;
use super::types::{
    MediaPlaybackState, MediaSnapshot, ResourceAction, ResourceFailure, ResourceKind,
};
use super::view::{ActionCallback, StateLens, loading_body};
use super::{
    AUDIO_WAVEFORM_BARS, ICON_AUDIO_WAVE, ICON_EXTERNAL, ICON_PAUSE, ICON_PLAY, ICON_RETRY,
    ICON_VOLUME_MUTE, ICON_VOLUME_ON, MEDIA_MUTE_KEY, MEDIA_PLAY_KEY, MEDIA_PROGRESS_KEY,
    MEDIA_VOLUME_KEY, RETRY_KEY,
};

pub(super) fn media_body<S: 'static>(
    kp: &str,
    state: &ResourceTabState,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: &StateLens<S>,
    on_action: &ActionCallback<S>,
) -> El {
    let snap = state.media_snapshot();
    if let MediaPlaybackState::Failed(failure) = &snap.state {
        return failure_card(kp, state, failure, theme, kit, lens, on_action);
    }

    let is_video = state.kind == ResourceKind::Video;
    let max_w = if is_video { 960.0 } else { 560.0 };
    let surface_section = if is_video {
        let toggle_lens = Rc::clone(lens);
        let mut frame = col()
            .key(format!("{kp}resource-video-stage"))
            .w_full()
            .max_w(max_w)
            .grow(1.0)
            .min_h(220.0)
            .radius(10.0)
            .fill(theme.sunken)
            .border(1.0, theme.rule)
            .clip_rounded(10.0);
        if let Some(player) = &state.player {
            frame = frame.child(
                el().key(format!("{kp}resource-video-surface"))
                    .w_full()
                    .h_full()
                    .video(player, SurfaceFit::Fit)
                    .cursor(Cursor::Pointer)
                    .role("button")
                    .label(tr(if snap.state == MediaPlaybackState::Playing {
                        "media.pause"
                    } else {
                        "media.play"
                    }))
                    .on_press(move |s: &mut S, tx: &mut Tx| toggle_lens(s).toggle_play(tx)),
            );
        } else {
            frame = frame.child(loading_body(kp, theme, kit, tr("media.loading")));
        }
        frame
    } else {
        audio_header_card(kp, state, &snap, theme, kit)
    };

    col()
        .key(format!("{kp}resource-media-body"))
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .px(24.0)
        .py(24.0)
        .gap(16.0)
        .items_center()
        .justify_center()
        .fill(theme.canvas)
        .child(surface_section)
        .child(media_controls_bar(
            kp,
            &snap,
            &player_a11y_label(state),
            max_w,
            theme,
            kit,
            lens,
        ))
}

fn audio_header_card(
    kp: &str,
    state: &ResourceTabState,
    snap: &MediaSnapshot,
    theme: WorkbenchTheme,
    kit: &Kit,
) -> El {
    let status_badge = match &snap.state {
        MediaPlaybackState::Loading => {
            Badge::new(tr("media.loading")).variant(BadgeVariant::Subtle)
        }
        MediaPlaybackState::Playing => Badge::new(tr("media.play")).variant(BadgeVariant::Accent),
        MediaPlaybackState::Ready => Badge::new(tr("media.pause")).variant(BadgeVariant::Neutral),
        MediaPlaybackState::Ended => Badge::new(tr("resource.audio")).variant(BadgeVariant::Subtle),
        MediaPlaybackState::Failed(_) => {
            Badge::new(tr("media.corrupt")).variant(BadgeVariant::Danger)
        }
    };
    let progress = snap
        .duration_secs
        .filter(|d| d.is_finite() && *d > 0.0)
        .map_or(0.0, |d| (snap.position_secs / d).clamp(0.0, 1.0) as f32);

    let mut waveform = row()
        .key(format!("{kp}resource-audio-waveform"))
        .w_full()
        .h(44.0)
        .gap(4.0)
        .items_center()
        .justify_center()
        .a11y_hidden();
    let total_bars = AUDIO_WAVEFORM_BARS.len() as f32;
    for (idx, amp) in AUDIO_WAVEFORM_BARS.iter().enumerate() {
        let lit = (idx as f32 / total_bars) <= progress && progress > 0.0;
        let color = if lit {
            theme.accent
        } else {
            theme.muted.alpha(if theme.dark { 0.30 } else { 0.24 })
        };
        waveform = waveform.child(
            el().key(format!("{kp}wave-bar-{idx}"))
                .w(4.0)
                .h((amp * 36.0).max(6.0))
                .radius(2.0)
                .fill(color),
        );
    }

    col()
        .key(format!("{kp}resource-audio-card"))
        .w_full()
        .max_w(560.0)
        .px(24.0)
        .py(20.0)
        .gap(16.0)
        .radius(12.0)
        .fill(theme.paper)
        .border(1.0, theme.rule)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(14.0)
                .child(
                    row()
                        .size(48.0, 48.0)
                        .radius(10.0)
                        .center()
                        .fill(theme.accent.alpha(if theme.dark { 0.18 } else { 0.11 }))
                        .a11y_hidden()
                        .child(icon(&ICON_AUDIO_WAVE, 24.0).color(theme.accent)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            text(state.path.file_name())
                                .font(theme.ui)
                                .color(theme.ink)
                                .truncate(),
                        )
                        .child(
                            text(audio_subtitle(state))
                                .font(theme.detail)
                                .color(theme.muted)
                                .truncate(),
                        ),
                )
                .child(
                    status_badge
                        .build(kit)
                        .key(format!("{kp}resource-audio-status")),
                ),
        )
        .child(waveform)
}

fn media_controls_bar<S: 'static>(
    kp: &str,
    snap: &MediaSnapshot,
    player_label: &str,
    max_width: f32,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: &StateLens<S>,
) -> El {
    let clock_font = theme.detail.mono().features("'tnum' 1");
    let cur_clock = format_clock(secs_to_duration(snap.position_secs));
    let total_clock = snap
        .duration_secs
        .map(secs_to_duration)
        .map_or_else(|| "--:--".to_owned(), format_clock);
    let has_duration = snap.duration_secs.is_some_and(|d| d.is_finite() && d > 0.0);
    let duration_max = snap
        .duration_secs
        .filter(|d| d.is_finite() && *d > 0.0)
        .map_or(1.0_f32, |d| d as f32);
    let slider_pos = if has_duration {
        (snap.position_secs as f32).clamp(0.0, duration_max)
    } else {
        0.0
    };

    let (scrub_lens, cancel_lens) = (Rc::clone(lens), Rc::clone(lens));
    let progress_slider = Slider::new(format!("{kp}{MEDIA_PROGRESS_KEY}"), slider_pos)
        .range(0.0..=duration_max)
        .knobless()
        .keyboard_step(5.0)
        .label(tr("media.progress"))
        .hide_label()
        .value_text(format!("{cur_clock} / {total_clock}"))
        .fill()
        .disabled(!has_duration)
        .on_change_tx(move |s: &mut S, secs, done, tx| {
            scrub_lens(s).scrub_to(f64::from(secs), done, tx)
        })
        .on_cancel_tx(move |s: &mut S, _| cancel_lens(s).cancel_scrub())
        .build(kit);

    let playing = snap.state == MediaPlaybackState::Playing;
    let play_lens = Rc::clone(lens);
    let play_btn = IconButton::new(if playing { &ICON_PAUSE } else { &ICON_PLAY })
        .variant(IconButtonVariant::Contrast)
        .control_size(ControlSize::Large)
        .label(tr(if playing { "media.pause" } else { "media.play" }))
        .shortcut("Space")
        .disabled(snap.state == MediaPlaybackState::Loading)
        .on_press(move |s: &mut S, tx: &mut Tx| play_lens(s).toggle_play(tx))
        .build(kit)
        .key(format!("{kp}{MEDIA_PLAY_KEY}"));

    let effective_vol = if snap.muted { 0.0 } else { snap.volume };
    let (mute_lens, vol_lens) = (Rc::clone(lens), Rc::clone(lens));
    let mute_btn = IconButton::new(if snap.muted || effective_vol <= 0.0 {
        &ICON_VOLUME_MUTE
    } else {
        &ICON_VOLUME_ON
    })
    .variant(IconButtonVariant::GhostMuted)
    .label(tr(if snap.muted {
        "media.unmute"
    } else {
        "media.mute"
    }))
    .shortcut("M")
    .disabled(!snap.has_sound)
    .on_press(move |s: &mut S, _: &mut Tx| mute_lens(s).toggle_mute())
    .build(kit)
    .key(format!("{kp}{MEDIA_MUTE_KEY}"));
    let volume_slider = Slider::new(format!("{kp}{MEDIA_VOLUME_KEY}"), effective_vol)
        .range(0.0..=1.0)
        .keyboard_step(0.1)
        .control_size(ControlSize::Small)
        .width(96.0)
        .label(tr("media.volume"))
        .hide_label()
        .value_text(format!("{:.0}%", effective_vol * 100.0))
        .disabled(!snap.has_sound)
        .on_change(move |s: &mut S, value, _| vol_lens(s).set_volume(value))
        .build(kit);

    col()
        .key(format!("{kp}resource-media-controls"))
        .role("region")
        .label(player_label.to_owned())
        .w_full()
        .max_w(max_width)
        .px(16.0)
        .py(12.0)
        .gap(10.0)
        .radius(10.0)
        .fill(theme.paper)
        .border(1.0, theme.rule)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(10.0)
                .child(
                    text(cur_clock)
                        .key(format!("{kp}resource-media-clock-current"))
                        .font(clock_font)
                        .color(theme.ink),
                )
                .child(progress_slider)
                .child(
                    text(total_clock)
                        .key(format!("{kp}resource-media-clock-total"))
                        .font(clock_font)
                        .color(theme.muted),
                ),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(play_btn)
                .child(spacer())
                .child(mute_btn)
                .child(volume_slider),
        )
}

pub(super) fn failure_card<S: 'static>(
    kp: &str,
    state: &ResourceTabState,
    failure: &ResourceFailure,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: &StateLens<S>,
    on_action: &ActionCallback<S>,
) -> El {
    let mut actions = row().items_center().gap(8.0);
    if failure.can_retry() {
        let (retry_lens, retry_act) = (Rc::clone(lens), Rc::clone(on_action));
        actions = actions.child(
            Button::new(tr("media.retry"))
                .variant(ButtonVariant::Neutral)
                .icon(&ICON_RETRY)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    retry_lens(s).retry();
                    retry_act(s, ResourceAction::Retry, tx);
                })
                .build(kit)
                .key(format!("{kp}{RETRY_KEY}")),
        );
    }
    let (reveal_path, open_path) = (state.abs_path.clone(), state.abs_path.clone());
    let (reveal_act, open_act) = (Rc::clone(on_action), Rc::clone(on_action));
    actions = actions
        .child(
            Button::new(tr("files.show_in_file_manager"))
                .variant(ButtonVariant::Outline)
                .icon(&glyphs::FOLDER)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    reveal_act(
                        s,
                        ResourceAction::RevealInFileManager(reveal_path.clone()),
                        tx,
                    );
                })
                .build(kit)
                .key(format!("{kp}resource-card-reveal")),
        )
        .child(
            Button::new(tr("files.open_entry"))
                .variant(ButtonVariant::Ghost)
                .icon(&ICON_EXTERNAL)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    open_act(s, ResourceAction::OpenExternally(open_path.clone()), tx);
                })
                .build(kit)
                .key(format!("{kp}resource-card-open")),
        );

    let mut card = col()
        .key(format!("{kp}resource-status-card"))
        .w_full()
        .max_w(480.0)
        .px(28.0)
        .py(24.0)
        .gap(12.0)
        .items_center()
        .child(
            row()
                .size(44.0, 44.0)
                .radius(10.0)
                .center()
                .fill(theme.warning.alpha(if theme.dark { 0.16 } else { 0.12 }))
                .a11y_hidden()
                .child(icon(&glyphs::WARNING, 22.0).color(theme.warning)),
        )
        .child(
            text(state.path.file_name())
                .key(format!("{kp}resource-status-filename"))
                .font(theme.ui)
                .color(theme.ink),
        )
        .child(
            text(failure.message(&state.path))
                .key(format!("{kp}resource-status-message"))
                .font(theme.ui)
                .color(theme.muted)
                .wrap_anywhere(),
        );

    if let Some(detail) = failure.detail() {
        card = card.child(
            text(detail)
                .key(format!("{kp}resource-status-detail"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }
    card = card.child(actions);

    col()
        .key(format!("{kp}resource-status-body"))
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .px(24.0)
        .py(24.0)
        .center()
        .fill(theme.canvas)
        .child(frosted_surface(card, theme, 12.0))
}

pub(super) fn viewer_a11y_label(state: &ResourceTabState) -> String {
    match &state.kind {
        ResourceKind::Audio | ResourceKind::Video => player_a11y_label(state),
        ResourceKind::Image => format!("{}: {}", tr("resource.image"), state.path.file_name()),
        ResourceKind::Loading | ResourceKind::Unsupported(_) => state.path.file_name().to_owned(),
    }
}

fn player_a11y_label(state: &ResourceTabState) -> String {
    let key = match &state.kind {
        ResourceKind::Video => "media.player_video",
        _ => "media.player_audio",
    };
    tr_fmt!(key, name => state.path.file_name())
}

fn audio_subtitle(state: &ResourceTabState) -> String {
    let mut parts = Vec::new();
    if let Some(probe) = &state.probe {
        parts.push(container_badge_label(probe.container).to_owned());
        if let Some(codec) = probe.codecs.first() {
            parts.push(codec.clone());
        }
    }
    if let Some(clip) = &state.audio_clip_player {
        let khz = f64::from(clip.sample_rate()) / 1000.0;
        let ch = match clip.channels() {
            1 => "Mono".to_owned(),
            2 => "Stereo".to_owned(),
            n => format!("{n} ch"),
        };
        parts.push(format!("{khz:.1} kHz · {ch}"));
    }
    if parts.is_empty() {
        tr("resource.audio")
    } else {
        parts.join(" · ")
    }
}

pub(super) fn container_badge_label(container: Container) -> &'static str {
    match container {
        Container::Png => "PNG",
        Container::Jpeg => "JPEG",
        Container::Gif => "GIF",
        Container::WebP => "WebP",
        Container::Bmp => "BMP",
        Container::Svg => "SVG",
        Container::Wav => "WAV",
        Container::MpegAudio => "MP3",
        Container::Aac => "AAC",
        Container::Flac => "FLAC",
        Container::Aiff => "AIFF",
        Container::Caf => "CAF",
        Container::Ogg => "Ogg",
        Container::IsoBmff => "MP4",
        Container::Matroska => "WebM/MKV",
    }
}
