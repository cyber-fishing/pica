use std::rc::Rc;

use rune::{El, KeyEvent, Tx, col, el, icon, row, text};
use rune_kit::{Badge, BadgeVariant, IconButton, IconButtonVariant, Kit, Spinner, Stage, glyphs};

use crate::i18n::tr;
use crate::theme::{WorkbenchTheme, focus_color};

use super::state::ResourceTabState;
use super::types::{ResourceAction, ResourceFailure, ResourceKind, SvgImageState};
use super::view_media::{container_badge_label, failure_card, media_body, viewer_a11y_label};
use super::{
    ICON_AUDIO_WAVE, ICON_EXTERNAL, ICON_VIDEO_FRAME, IMAGE_STAGE_KEY, NEXT_IMAGE_KEY,
    OPEN_EXTERNAL_KEY, PREV_IMAGE_KEY, RESOURCE_VIEWER_KEY, REVEAL_KEY,
};

pub(super) type StateLens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut ResourceTabState>;
pub(super) type ActionCallback<S> = Rc<dyn Fn(&mut S, ResourceAction, &mut Tx)>;

#[cfg(test)]
#[must_use]
pub(crate) fn view<S: 'static>(
    state: &ResourceTabState,
    theme: WorkbenchTheme,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ResourceTabState + 'static,
    on_action: impl Fn(&mut S, ResourceAction, &mut Tx) + 'static,
) -> El {
    view_scoped("", state, theme, lens, on_action)
}

/// Renders the standalone resource viewer scoped by split-pane `key_prefix` (#549).
#[must_use]
pub(crate) fn view_scoped<S: 'static>(
    key_prefix: &str,
    state: &ResourceTabState,
    theme: WorkbenchTheme,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ResourceTabState + 'static,
    on_action: impl Fn(&mut S, ResourceAction, &mut Tx) + 'static,
) -> El {
    let kit = theme.kit();
    let lens: StateLens<S> = Rc::new(lens);
    let on_action: ActionCallback<S> = Rc::new(on_action);
    let (key_lens, key_action) = (Rc::clone(&lens), Rc::clone(&on_action));

    let header = header_bar(key_prefix, state, theme, &kit, &on_action);
    let body = match &state.kind {
        ResourceKind::Loading => loading_body(key_prefix, theme, &kit, tr("media.loading")),
        ResourceKind::Image => image_body(key_prefix, state, theme, &kit, &lens, &on_action),
        ResourceKind::Audio | ResourceKind::Video => {
            media_body(key_prefix, state, theme, &kit, &lens, &on_action)
        }
        ResourceKind::Unsupported(reason) => failure_card(
            key_prefix,
            state,
            &ResourceFailure::Unsupported(reason.clone()),
            theme,
            &kit,
            &lens,
            &on_action,
        ),
    };

    col()
        .key(format!("{key_prefix}{RESOURCE_VIEWER_KEY}"))
        .role("region")
        .label(viewer_a11y_label(state))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(theme.canvas)
        .focusable(true)
        .focus_on_press()
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_key(move |s: &mut S, event: &KeyEvent, tx: &mut Tx| {
            let outcome = key_lens(s).handle_key_event(event, tx);
            if let Some(action) = outcome.action {
                key_action(s, action, tx);
            }
            outcome.handled
        })
        .child(header)
        .child(el().w_full().h(1.0).fill(theme.rule).a11y_hidden())
        .child(body)
}

pub(super) fn header_bar<S: 'static>(
    kp: &str,
    state: &ResourceTabState,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_action: &ActionCallback<S>,
) -> El {
    let kind_icon = match &state.kind {
        ResourceKind::Image => &glyphs::FILE_IMAGE,
        ResourceKind::Audio => &ICON_AUDIO_WAVE,
        ResourceKind::Video => &ICON_VIDEO_FRAME,
        ResourceKind::Loading => &glyphs::FILE,
        ResourceKind::Unsupported(_) => &glyphs::WARNING,
    };

    let mut left = row()
        .key(format!("{kp}resource-header-left"))
        .items_center()
        .gap(8.0)
        .grow(1.0)
        .min_w(0.0)
        .child(icon(kind_icon, 16.0).color(theme.muted).a11y_hidden())
        .child(
            text(state.path.file_name())
                .key(format!("{kp}resource-header-title"))
                .font(theme.ui)
                .color(theme.ink)
                .truncate(),
        );

    if let Some(probe) = &state.probe {
        left = left.child(
            Badge::new(container_badge_label(probe.container))
                .variant(BadgeVariant::Neutral)
                .mono()
                .build(kit)
                .key(format!("{kp}resource-format-badge")),
        );
    }
    let dims = match &state.kind {
        ResourceKind::Image if state.is_svg() => match &state.svg_image {
            SvgImageState::Ready { intrinsic_size, .. } => Some((
                intrinsic_size[0].round().max(1.0) as u32,
                intrinsic_size[1].round().max(1.0) as u32,
            )),
            _ => None,
        },
        ResourceKind::Image => state
            .raster_natural_size()
            .map(|[w, h]| (w as u32, h as u32)),
        ResourceKind::Video => state.media_snapshot().natural_size,
        _ => None,
    };
    if let Some((w, h)) = dims {
        left = left.child(
            Badge::new(format!("{w} × {h}"))
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(kit)
                .key(format!("{kp}resource-dimensions-badge")),
        );
    }

    let mut right = row()
        .key(format!("{kp}resource-header-actions"))
        .items_center()
        .gap(4.0);
    if state.kind == ResourceKind::Image {
        let (prev, next) = (state.previous_image().cloned(), state.next_image().cloned());
        if prev.is_some() || next.is_some() {
            let (prev_act, next_act) = (Rc::clone(on_action), Rc::clone(on_action));
            let (prev_off, next_off) = (prev.is_none(), next.is_none());
            right = right
                .child(
                    IconButton::new(&glyphs::CHEVRON_LEFT)
                        .variant(IconButtonVariant::GhostMuted)
                        .label(tr("resource.previous_image"))
                        .disabled(prev_off)
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            if let Some(p) = prev.clone() {
                                prev_act(s, ResourceAction::BrowseImage(p), tx);
                            }
                        })
                        .build(kit)
                        .key(format!("{kp}{PREV_IMAGE_KEY}")),
                )
                .child(
                    IconButton::new(&glyphs::CHEVRON_RIGHT)
                        .variant(IconButtonVariant::GhostMuted)
                        .label(tr("resource.next_image"))
                        .disabled(next_off)
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            if let Some(p) = next.clone() {
                                next_act(s, ResourceAction::BrowseImage(p), tx);
                            }
                        })
                        .build(kit)
                        .key(format!("{kp}{NEXT_IMAGE_KEY}")),
                )
                .child(header_divider(theme));
        }

        if (state.stage_zoom.scale() - 1.0).abs() > 0.01 {
            left = left.child(
                text(format!("{}%", state.image_zoom_percent()))
                    .key(format!("{kp}resource-zoom-percent"))
                    .font(theme.caption)
                    .color(theme.muted),
            );
        }
    }

    let (reveal_path, open_path) = (state.abs_path.clone(), state.abs_path.clone());
    let (reveal_act, open_act) = (Rc::clone(on_action), Rc::clone(on_action));
    right = right
        .child(
            IconButton::new(&glyphs::FOLDER)
                .variant(IconButtonVariant::GhostMuted)
                .label(tr("files.show_in_file_manager"))
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    reveal_act(
                        s,
                        ResourceAction::RevealInFileManager(reveal_path.clone()),
                        tx,
                    );
                })
                .build(kit)
                .key(format!("{kp}{REVEAL_KEY}")),
        )
        .child(
            IconButton::new(&ICON_EXTERNAL)
                .variant(IconButtonVariant::GhostMuted)
                .label(tr("files.open_entry"))
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    open_act(s, ResourceAction::OpenExternally(open_path.clone()), tx);
                })
                .build(kit)
                .key(format!("{kp}{OPEN_EXTERNAL_KEY}")),
        );

    row()
        .key(format!("{kp}resource-header"))
        .w_full()
        .h(44.0)
        .px(16.0)
        .gap(12.0)
        .items_center()
        .justify_between()
        .fill(theme.paper)
        .child(left)
        .child(right)
}

pub(super) fn header_divider(theme: WorkbenchTheme) -> El {
    el().w(1.0).h(16.0).mx(2.0).fill(theme.rule).a11y_hidden()
}

pub(super) fn loading_body(kp: &str, theme: WorkbenchTheme, kit: &Kit, label: String) -> El {
    col()
        .key(format!("{kp}resource-loading"))
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .center()
        .gap(12.0)
        .fill(theme.canvas)
        .child(Spinner::new().size(24.0).color(theme.accent).build(kit))
        .child(text(label).font(theme.ui).color(theme.muted))
}

pub(super) fn image_body<S: 'static>(
    kp: &str,
    state: &ResourceTabState,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: &StateLens<S>,
    on_action: &ActionCallback<S>,
) -> El {
    let is_svg = state.is_svg();
    let (natural, pixels_ref) = if is_svg {
        match &state.svg_image {
            SvgImageState::Failed(error) => {
                return failure_card(
                    kp,
                    state,
                    &ResourceFailure::ImageDecode(error.clone()),
                    theme,
                    kit,
                    lens,
                    on_action,
                );
            }
            SvgImageState::Ready {
                pixels,
                intrinsic_size,
                ..
            } => (*intrinsic_size, pixels),
            SvgImageState::Idle | SvgImageState::Loading => {
                return loading_body(kp, theme, kit, tr("resource.image_loading"));
            }
        }
    } else {
        let Some(img) = &state.decoded_image else {
            return loading_body(kp, theme, kit, tr("resource.image_loading"));
        };
        if let Some(error) = img.error() {
            return failure_card(
                kp,
                state,
                &ResourceFailure::ImageDecode(error.to_string()),
                theme,
                kit,
                lens,
                on_action,
            );
        }
        let Some(natural) = state.raster_natural_size().filter(|_| img.is_ready()) else {
            return loading_body(kp, theme, kit, tr("resource.image_loading"));
        };
        (natural, img.pixels())
    };

    let pixels_el = el()
        .key(format!("{kp}resource-image-pixels"))
        .role("img")
        .label(state.path.file_name().to_owned())
        .pixels(pixels_ref);
    let stage_lens = Rc::clone(lens);
    let stage = Stage::new(
        move |s: &mut S| &mut stage_lens(s).stage_zoom,
        natural,
        pixels_el,
    )
    .grows(is_svg)
    .labels(
        tr("menu.zoom_in"),
        tr("menu.zoom_out"),
        tr("pdf.zoom_fit_page"),
        tr("resource.image"),
    )
    .build(&state.stage_zoom, kit, state.viewport_size)
    .key(format!("{kp}artifact-stage"));

    let (layout_lens, wheel_lens, wheel_action) =
        (Rc::clone(lens), Rc::clone(lens), Rc::clone(on_action));
    col()
        .key(format!("{kp}{IMAGE_STAGE_KEY}"))
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .on_layout_tx(move |s: &mut S, rect, tx| {
            let tab = layout_lens(s);
            let prev = tab.viewport_size;
            if (prev[0] - rect[2]).abs() < 0.5 && (prev[1] - rect[3]).abs() < 0.5 {
                tx.live_only();
            } else {
                tab.set_viewport_size([rect[2], rect[3]]);
            }
        })
        .on_wheel(move |s: &mut S, ev, tx| {
            if let Some(action) = wheel_lens(s).handle_image_wheel(ev) {
                wheel_action(s, action, tx);
                true
            } else {
                false
            }
        })
        .child(stage)
}
