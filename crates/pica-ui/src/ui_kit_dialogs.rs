//! Shared dialog footers, `rune_kit::Dialog` mounting helpers, and spotlight overlays.

use rune::{Cursor, El, KeyEvent, Spring, SpringPair, Transition, Tx, col, el, row};
use rune_kit::{Button, ButtonVariant, Dialog, Kit};

use crate::theme::{WorkbenchTheme, frosted_surface};

/// Standard `Cancel` + `Confirm` dialog footer row.
#[allow(clippy::too_many_arguments)]
pub(crate) fn dialog_footer<S: 'static>(
    kit: &Kit,
    cancel_label: String,
    on_cancel: impl Fn(&mut S) + 'static,
    confirm_label: String,
    confirm_variant: ButtonVariant,
    confirm_disabled: bool,
    on_confirm: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    dialog_footer_tx(
        kit,
        cancel_label,
        move |s: &mut S, _: &mut Tx| on_cancel(s),
        confirm_label,
        confirm_variant,
        confirm_disabled,
        on_confirm,
    )
}

/// Standard `Cancel` + `Confirm` dialog footer row whose Cancel callback receives [`Tx`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn dialog_footer_tx<S: 'static>(
    kit: &Kit,
    cancel_label: String,
    on_cancel: impl Fn(&mut S, &mut Tx) + 'static,
    confirm_label: String,
    confirm_variant: ButtonVariant,
    confirm_disabled: bool,
    on_confirm: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let mut confirm = Button::new(confirm_label)
        .variant(confirm_variant)
        .disabled(confirm_disabled)
        .on_press(on_confirm)
        .build(kit);
    if !confirm_disabled {
        confirm = confirm.cursor(Cursor::Pointer);
    }
    row()
        .gap(8.0)
        .child(
            Button::new(cancel_label)
                .variant(ButtonVariant::Neutral)
                .on_press(on_cancel)
                .build(kit)
                .cursor(Cursor::Pointer),
        )
        .child(confirm)
}

/// Mounts a standard padded `rune_kit::Dialog` with soft-broken title into `overlays`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn mount_dialog<S: 'static>(
    key: &'static str,
    title: &str,
    description: Option<&str>,
    width: f32,
    height: Option<f32>,
    body: El,
    footer: El,
    on_close: impl Fn(&mut S) + Clone + 'static,
    kit: &Kit,
    overlays: &mut Vec<El>,
) {
    mount_dialog_tx(
        key,
        title,
        description,
        width,
        height,
        body,
        footer,
        move |s: &mut S, _: &mut Tx| on_close(s),
        kit,
        overlays,
    );
}

/// Mounts a standard padded `rune_kit::Dialog` whose close callback receives [`Tx`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn mount_dialog_tx<S: 'static>(
    key: &'static str,
    title: &str,
    description: Option<&str>,
    width: f32,
    height: Option<f32>,
    body: El,
    footer: El,
    on_close: impl Fn(&mut S, &mut Tx) + Clone + 'static,
    kit: &Kit,
    overlays: &mut Vec<El>,
) {
    let mut dlg = Dialog::new(key, crate::text_bounds::soft_break_unbreakable(title))
        .open(true)
        .width(width)
        .body_padded(true)
        .close_button(false)
        .child(body)
        .footer(footer)
        .on_close_tx(on_close);
    if let Some(desc) = description {
        dlg = dlg.description(crate::text_bounds::soft_break_unbreakable(desc));
    }
    dlg = match height {
        Some(h) => dlg.height(h),
        None => dlg.fit(),
    };
    dlg.build(kit, overlays);
}

/// Derives a `rune-kit::Kit` whose primary dialog surface uses Pica's opaque raised surface.
#[must_use]
pub(crate) fn frosted_dialog_kit(theme: WorkbenchTheme) -> Kit {
    let mut kit = theme.kit();
    kit.c.layer_01 = theme.raised;
    kit
}

pub(crate) fn overlay_transition(initial_scale: f32) -> Transition {
    Transition::scale(initial_scale)
        .combined(Transition::opacity())
        .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH))
}

type BackdropDismissTxFn<S> = Box<dyn Fn(&mut S, &mut Tx)>;

/// Dismissal strategy for [`spotlight_modal`].
pub(crate) enum SpotlightDismiss<S: 'static> {
    /// Traps focus and dismisses on scrim click with `&mut Tx` (e.g. restoring prior focus).
    BackdropTx(BackdropDismissTxFn<S>),
}

/// Geometry and keying parameters for [`spotlight_modal`].
pub(crate) struct SpotlightConfig {
    pub overlay_key: &'static str,
    pub panel_key: &'static str,
    pub a11y_label: String,
    pub max_w: f32,
    pub max_h: Option<f32>,
    /// `None` centers vertically; `Some(pt)` pins top-aligned with top inset `pt`.
    pub top_inset: Option<f32>,
    pub pad: f32,
    pub gap: f32,
    pub radius: f32,
    pub initial_scale: f32,
}

/// Shared frosted Spotlight overlay shell used by Command Palette (`Mod+Shift+P`)
/// and Quick Open (`Mod+P`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn spotlight_modal<S: 'static>(
    config: SpotlightConfig,
    theme: WorkbenchTheme,
    header: Option<El>,
    search_input: El,
    divider: bool,
    body: El,
    dismiss: SpotlightDismiss<S>,
    on_key_preview: impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool + 'static,
) -> El {
    let mut panel = col()
        .key(config.panel_key)
        .w_full()
        .max_w(config.max_w)
        .px(config.pad)
        .py(config.pad)
        .gap(config.gap);
    if let Some(mh) = config.max_h {
        panel = panel.max_h(mh);
    }
    if let Some(hdr) = header {
        panel = panel.child(hdr);
    }
    panel = panel.child(search_input);
    if divider {
        panel = panel.child(el().w_full().h(1.0).fill(theme.rule));
    }
    panel = panel.child(body);

    let card = frosted_surface(panel, theme, config.radius)
        .role("presentation")
        .cursor(Cursor::Default)
        .transition(overlay_transition(config.initial_scale))
        .on_press(|_: &mut S| {});

    let mut overlay = col()
        .key(config.overlay_key)
        .role("dialog")
        .label(config.a11y_label)
        .cursor(Cursor::Default)
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .px(16.0)
        .fill(theme.kit().c.scrim);
    overlay = match config.top_inset {
        Some(top) => overlay.items_center().pt(top),
        None => overlay.center(),
    };
    overlay = match dismiss {
        SpotlightDismiss::BackdropTx(cb) => overlay.modal(true, |_: &mut S| {}).on_press(cb),
    };
    overlay.on_key_preview(on_key_preview).child(card)
}
