//! Reusable low-level form controls shared by the four Syntax Studio building
//! blocks (`form_style_blocks` and `form_custom_blocks`).

use std::rc::Rc;

use pica_markdown::{CustomBlockRule, CustomInlineRule};
use pica_settings::SyntaxStylesSettings;
use rune::{Color, Cursor, El, TextEdit, col, el, row, text, text_input};

use super::draft::SyntaxStudioState;
use super::model::{StudioInspectorForm, StudioSelection};
use super::view::{StudioDispatch, StudioHostAction, StudioLens, choices_with_disabled};
use crate::i18n::tr;
use crate::setting_item::{NumericSpec, SettingItemMeta, TextItemOptions, text_item};
use crate::style_customizer::{COLOR_CHIPS, StyleColorSlot, SyntaxStyleTarget};
use crate::theme::{WorkbenchTheme, focus_color, resolve_color_spec};

const WEIGHT_VALUES: [Option<u16>; 4] = [None, Some(500), Some(600), Some(700)];

pub(super) fn block_section(
    key: &'static str,
    title: String,
    content: El,
    theme: WorkbenchTheme,
) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .pt(10.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.45))
        .child(text(title).font(theme.caption_strong).color(theme.muted))
        .child(content)
}

/// Color swatch palette + custom HEX input shared by all 4 form blocks.
///
/// The palette stays below the last field of the active element so switching
/// between color slots never shifts field labels vertically.
#[allow(clippy::too_many_arguments)]
pub(super) fn color_slot_control<S: 'static>(
    key_prefix: &'static str,
    title: String,
    current: Option<&str>,
    slot: StyleColorSlot,
    is_border: bool,
    show_palette: bool,
    disabled: bool,
    disabled_reason: &str,
    studio: &SyntaxStudioState,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let (custom, selected_slot) = match &studio.selection {
        StudioSelection::Builtin(_) => (false, studio.color_slot),
        StudioSelection::CustomInline { .. } => (true, studio.color_slot),
        StudioSelection::CustomBlock { .. } => (
            true,
            if studio.color_slot == (StyleColorSlot::Foreground, false) {
                (StyleColorSlot::Background, false)
            } else {
                studio.color_slot
            },
        ),
    };
    let active = selected_slot == (slot, is_border);
    let palette_prefix = match selected_slot {
        (_, true) => "studio-custom-border",
        (StyleColorSlot::Foreground, _) if custom => "studio-custom-fg",
        (StyleColorSlot::Foreground, _) => "studio-fg",
        (StyleColorSlot::Background, _) if custom => "studio-custom-bg",
        (StyleColorSlot::Background, _) => "studio-bg",
        (StyleColorSlot::Accent, _) if custom => "studio-custom-accent",
        (StyleColorSlot::Accent, _) => "studio-accent",
    };
    let active_value = match selected_slot {
        (_, true) => &studio.form.hex_border,
        (StyleColorSlot::Foreground, _) => &studio.form.hex_fg,
        (StyleColorSlot::Background, _) => &studio.form.hex_bg,
        (StyleColorSlot::Accent, _) => &studio.form.hex_accent,
    };
    let mut swatches = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(4.0)
        .items_center();
    let mut reset = None;
    for (token, name_key) in COLOR_CHIPS {
        if token.is_some() && !show_palette {
            continue;
        }
        let selected = token == Some(active_value.text.as_str());
        let (kpref, target_slot, target_border) = if token.is_some() {
            (palette_prefix, selected_slot.0, selected_slot.1)
        } else {
            (key_prefix, slot, is_border)
        };
        let swatch = token.and_then(|t| resolve_color_spec(t, theme));
        let label = tr(name_key);
        let (l, d) = (Rc::clone(lens), Rc::clone(dispatch));
        let tok = token.map(str::to_owned);
        let slug = token.unwrap_or("default");

        let mut chip = row()
            .key(format!("{kpref}-{slug}"))
            .role("radio")
            .help(label.clone())
            .label(label)
            .checked(selected)
            .disabled(disabled)
            .shrink_by(0.0)
            .size(26., 26.)
            .center()
            .radius(5.0)
            .fill(if selected {
                theme.active_tab
            } else {
                Color::TRANSPARENT
            })
            .border(
                1.0,
                if selected {
                    theme.accent
                } else {
                    Color::TRANSPARENT
                },
            )
            .focus_ring(1.5, 1.0, focus_color(theme));
        if !disabled {
            chip = chip
                .focusable(true)
                .cursor(Cursor::Pointer)
                .hover(theme.hover)
                .on_press(move |host: &mut S, tx: &mut rune::Tx| {
                    if l(host).set_selected_color(target_slot, target_border, tok.clone()) {
                        d(host, StudioHostAction::PreviewChanged, Some(tx));
                    }
                });
        }
        chip = chip.child(match swatch {
            Some(c) => el().size(18., 18.).radius(9.).fill(c),
            None => text("↺")
                .font(theme.detail)
                .color(theme.muted)
                .a11y_hidden(),
        });
        if token.is_none() {
            reset = Some(chip.role("button"));
        } else {
            swatches = swatches.child(chip);
        }
    }

    let edit_ref: &TextEdit = if is_border {
        &studio.form.hex_border
    } else {
        match slot {
            StyleColorSlot::Foreground => &studio.form.hex_fg,
            StyleColorSlot::Background => &studio.form.hex_bg,
            StyleColorSlot::Accent => &studio.form.hex_accent,
        }
    };
    let preview_swatch = current.and_then(|c| resolve_color_spec(c, theme));
    let (l_edit, l_chg, d_chg, focus) = (
        Rc::clone(lens),
        Rc::clone(lens),
        Rc::clone(dispatch),
        Rc::clone(lens),
    );
    let hex_key = format!(
        "settings-style-hex-{}",
        if is_border { "border" } else { slot.slug() }
    );
    let mut hex_input = text_input(edit_ref, theme.mono_xs)
        .key(hex_key)
        .role("textbox")
        .label(title.clone())
        .placeholder(tr("syntax_studio.inherited"), theme.muted)
        .single_line()
        .color(if disabled {
            theme.muted.alpha(0.65)
        } else {
            theme.ink
        })
        .caret(theme.accent, theme.selection)
        .grow(1.0)
        .min_w(0.0)
        .px(8.0)
        .py(4.0)
        .fill(theme.paper)
        .radius(5.0)
        .focus_ring(1.5, 1.0, focus_color(theme));
    if !disabled {
        hex_input = hex_input
            .on_focus_change(move |host: &mut S, focused, _| {
                if focused {
                    focus(host).color_slot = (slot, is_border);
                }
            })
            .on_edit(move |host| {
                let f = &mut l_edit(host).form;
                if is_border {
                    &mut f.hex_border
                } else {
                    match slot {
                        StyleColorSlot::Foreground => &mut f.hex_fg,
                        StyleColorSlot::Background => &mut f.hex_bg,
                        StyleColorSlot::Accent => &mut f.hex_accent,
                    }
                }
            })
            .on_input_change(move |host, tx| {
                if l_chg(host).apply_color_input(slot, is_border) {
                    d_chg(host, StudioHostAction::PreviewChanged, Some(tx));
                }
            });
    } else {
        hex_input = hex_input.disabled(true);
    }

    let select = Rc::clone(lens);
    let mut pick = row()
        .key(format!("{key_prefix}-select"))
        .role("button")
        .label(title.clone())
        .disabled(disabled)
        .items_center()
        .px(6.)
        .gap(8.)
        .h(30.)
        .w(124.)
        .radius(6.)
        .fill(if active && !disabled {
            theme.accent.alpha(0.10)
        } else {
            Color::TRANSPARENT
        })
        .child(
            el().size(16., 16.)
                .radius(5.)
                .fill(preview_swatch.unwrap_or(match slot {
                    StyleColorSlot::Foreground => theme.ink,
                    StyleColorSlot::Background => theme.paper,
                    StyleColorSlot::Accent => theme.accent,
                }))
                .border(1., theme.rule),
        )
        .child(
            text(title)
                .font(theme.label_sm)
                .color(if disabled {
                    theme.muted.alpha(0.65)
                } else if active {
                    theme.accent
                } else {
                    theme.ink
                })
                .min_w(0.)
                .truncate(),
        );
    if disabled {
        pick = pick.help(disabled_reason.to_owned());
    } else {
        pick = pick
            .focusable(true)
            .cursor(Cursor::Pointer)
            .hover(theme.hover)
            .focus_ring(1., 1., focus_color(theme))
            .on_press(move |host: &mut S| select(host).color_slot = (slot, is_border));
    }
    let mut control = col().key(key_prefix).w_full().min_w(0.).gap(6.).child(
        row()
            .w_full()
            .min_w(0.)
            .items_center()
            .gap(6.)
            .child(pick)
            .child(hex_input)
            .children(reset),
    );
    if show_palette {
        control = control.child(swatches);
        if let Some(err) = &studio.form.hex_error {
            control = control.child(
                text(err.clone())
                    .font(theme.caption)
                    .color(theme.error)
                    .wrap_anywhere(),
            );
        }
    }
    control
}

#[allow(clippy::too_many_arguments)]
fn studio_number_row<S: 'static>(
    key: &'static str,
    title: String,
    state: &rune_kit::NumberFieldState,
    controlled: Option<f64>,
    spec: NumericSpec,
    with_slider: bool,
    disabled: bool,
    disabled_reason: &str,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
    field_fn: impl Fn(&mut StudioInspectorForm) -> &mut rune_kit::NumberFieldState + Clone + 'static,
    on_live: impl Fn(&mut SyntaxStudioState, Option<f64>) -> bool + Clone + 'static,
    on_commit: impl Fn(&mut SyntaxStudioState, Option<f64>) -> bool + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let error = spec.live_error(state);
    let (l_edit, l_chg, d_chg, l_com, d_com) = (
        Rc::clone(lens),
        Rc::clone(lens),
        Rc::clone(dispatch),
        Rc::clone(lens),
        Rc::clone(dispatch),
    );
    let com_cb = on_commit.clone();

    let mut field = rune_kit::NumberField::new(state)
        .label(title.clone())
        .range(spec.min..=spec.max)
        .step(spec.step)
        .decimals(spec.decimals)
        .fixed_decimals(spec.fixed_decimals)
        .allow_empty(spec.allow_empty)
        .stepper(!with_slider)
        .width(None)
        .disabled(disabled)
        .invalid(error.is_some())
        .controlled_value(controlled)
        .on_edit(move |host: &mut S| field_fn(&mut l_edit(host).form))
        .on_change_tx(move |host: &mut S, val, tx| {
            if let Some(v) = val
                && on_live(l_chg(host), Some(v))
            {
                d_chg(host, StudioHostAction::PreviewChanged, Some(tx));
            }
        })
        .on_commit_tx(move |host: &mut S, val, tx| {
            if com_cb(l_com(host), val) {
                d_com(host, StudioHostAction::PreviewChanged, Some(tx));
            }
        });
    if let Some(unit) = spec.unit {
        field = field.suffix(unit);
    }
    if disabled && !disabled_reason.is_empty() {
        field = field.description(disabled_reason.to_owned());
    }

    let mut r = row().w_full().min_w(0.).gap(10.).items_center().child(
        text(title.clone())
            .w(if with_slider { 80. } else { 112. })
            .font(theme.label_sm)
            .color(if disabled {
                theme.muted.alpha(0.65)
            } else {
                theme.ink
            })
            .wrap_anywhere(),
    );
    if with_slider {
        let (drag, preview) = (Rc::clone(lens), Rc::clone(dispatch));
        let slider = rune_kit::Slider::new(
            format!("{key}-slider"),
            controlled.unwrap_or(spec.min) as f32,
        )
        .label(title)
        .range(spec.min as f32..=spec.max as f32)
        .step(spec.step as f32)
        .keyboard_step(spec.step as f32)
        .hide_label()
        .fill()
        .disabled(disabled)
        .on_change_tx(move |host: &mut S, value, _, tx| {
            if on_commit(drag(host), Some(f64::from(value))) {
                preview(host, StudioHostAction::PreviewChanged, Some(tx));
            }
        })
        .build(&kit);
        r = r
            .child(row().min_w(0.).grow(1.).child(slider))
            .child(field.build(&kit).key(key).w(74.).shrink_by(0.));
    } else {
        r = r.child(field.build(&kit).key(key).grow(1.).min_w(90.));
    }

    col()
        .key(format!("{key}-row"))
        .w_full()
        .min_w(0.)
        .gap(3.)
        .child(r)
        .children(error.map(|err| {
            text(err)
                .font(theme.caption)
                .color(theme.error)
                .wrap_anywhere()
        }))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn builtin_num_row<S: 'static>(
    key: &'static str,
    title: String,
    state: &rune_kit::NumberFieldState,
    controlled: Option<f64>,
    spec: NumericSpec,
    disabled: bool,
    dis_reason: &str,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
    field_fn: impl Fn(&mut StudioInspectorForm) -> &mut rune_kit::NumberFieldState + Clone + 'static,
    apply_fn: impl Fn(&mut SyntaxStylesSettings, Option<f64>) + Clone + 'static,
) -> El {
    let a_live = apply_fn.clone();
    studio_number_row(
        key,
        title,
        state,
        controlled,
        spec,
        true,
        disabled,
        dis_reason,
        theme,
        lens,
        dispatch,
        field_fn,
        move |st, v| st.update_styles_live(|s| a_live(s, v)),
        move |st, v| st.update_styles(|s| apply_fn(s, v)),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn custom_inline_num_row<S: 'static>(
    key: &'static str,
    title: String,
    state: &rune_kit::NumberFieldState,
    controlled: Option<f64>,
    spec: NumericSpec,
    disabled: bool,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
    field_fn: impl Fn(&mut StudioInspectorForm) -> &mut rune_kit::NumberFieldState + Clone + 'static,
    apply_fn: impl Fn(&mut CustomInlineRule, Option<f64>) + Clone + 'static,
) -> El {
    let a_live = apply_fn.clone();
    studio_number_row(
        key,
        title,
        state,
        controlled,
        spec,
        false,
        disabled,
        "",
        theme,
        lens,
        dispatch,
        field_fn,
        move |st, v| st.mutate_selected_inline(|r| a_live(r, v)),
        move |st, v| st.mutate_selected_inline(|r| apply_fn(r, v)),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn custom_block_num_row<S: 'static>(
    key: &'static str,
    title: String,
    state: &rune_kit::NumberFieldState,
    controlled: Option<f64>,
    spec: NumericSpec,
    disabled: bool,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
    field_fn: impl Fn(&mut StudioInspectorForm) -> &mut rune_kit::NumberFieldState + Clone + 'static,
    apply_fn: impl Fn(&mut CustomBlockRule, Option<f64>) + Clone + 'static,
) -> El {
    let a_live = apply_fn.clone();
    studio_number_row(
        key,
        title,
        state,
        controlled,
        spec,
        false,
        disabled,
        "",
        theme,
        lens,
        dispatch,
        field_fn,
        move |st, v| st.mutate_selected_block(|r| a_live(r, v)),
        move |st, v| st.mutate_selected_block(|r| apply_fn(r, v)),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn custom_text_row<S: 'static>(
    key: &'static str,
    title: String,
    value: &TextEdit,
    placeholder: &str,
    disabled: bool,
    error: Option<String>,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
    field_fn: impl Fn(&mut StudioInspectorForm) -> &mut TextEdit + 'static,
) -> El {
    let (l_edit, l_chg, d_chg) = (Rc::clone(lens), Rc::clone(lens), Rc::clone(dispatch));
    text_item(
        SettingItemMeta::new(key, title)
            .stacked()
            .disabled(disabled)
            .error(error),
        value,
        TextItemOptions {
            placeholder: placeholder.to_owned(),
            ..TextItemOptions::default()
        },
        theme,
        move |host: &mut S| field_fn(&mut l_edit(host).form),
        move |host: &mut S, tx| {
            if l_chg(host).apply_custom_text_fields() {
                d_chg(host, StudioHostAction::PreviewChanged, Some(tx));
            }
        },
    )
}

pub(super) fn weight_row<S: 'static>(
    target: SyntaxStyleTarget,
    weight: Option<u16>,
    disabled: bool,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let weight_labels = [
        tr("settings.style_default"),
        "500".to_owned(),
        "600".to_owned(),
        "700".to_owned(),
    ];
    let weight_idx = WEIGHT_VALUES.iter().position(|&w| w == weight).unwrap_or(0);
    let (l, d) = (Rc::clone(lens), Rc::clone(dispatch));
    row()
        .items_center()
        .w_full()
        .justify_between()
        .flex_wrap()
        .gap(4.)
        .child(
            text(tr("settings.style_weight"))
                .font(theme.label_sm)
                .color(if disabled {
                    theme.muted.alpha(0.65)
                } else {
                    theme.ink
                }),
        )
        .child(choices_with_disabled(
            "studio-builtin-weight",
            tr("settings.style_weight"),
            &weight_labels,
            weight_idx,
            false,
            disabled,
            theme,
            move |host: &mut S, idx, tx| {
                let w = WEIGHT_VALUES.get(idx).copied().flatten();
                if l(host).update_styles(|s| {
                    if let Some(inl) = target.inline_mut(s) {
                        inl.weight = w;
                    } else if let Some(blk) = target.block_mut(s) {
                        blk.weight = w;
                    }
                }) {
                    d(host, StudioHostAction::PreviewChanged, Some(tx));
                }
            },
        ))
}
