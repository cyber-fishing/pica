//! Visual inspector form for built-in Markdown syntax styles (`[styles.*]` in
//! `settings.toml`), built strictly from `#447` `setting_item::*` and `#516` `ui_kit::*`.

use std::rc::Rc;

use rune::{El, col, row, text};

use super::draft::SyntaxStudioState;
use super::inspector::color_editor_item;
use super::model::{
    SPEC_BLOCK_BORDER_BOTTOM, SPEC_BLOCK_BORDER_LEFT, SPEC_BLOCK_LH, SPEC_BLOCK_MARGIN,
    SPEC_BLOCK_PADDING_X, SPEC_BLOCK_PADDING_Y, SPEC_BLOCK_RADIUS, SPEC_BLOCK_SCALE,
    SPEC_INLINE_RADIUS, SPEC_INLINE_SCALE, StudioScope, builtin_block_defaults,
};
use super::view::{StudioDispatch, StudioHostAction, StudioLens};
use crate::i18n::tr;
use crate::setting_item::{SettingItemMeta, boolean_item};
use crate::style_customizer::{StyleColorSlot, SyntaxStyleTarget};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip_tx, notice_banner};

const WEIGHT_VALUES: [Option<u16>; 4] = [None, Some(500), Some(600), Some(700)];

#[allow(clippy::too_many_lines)]
pub(super) fn builtin_inspector<S: 'static>(
    studio: &SyntaxStudioState,
    target: SyntaxStyleTarget,
    theme: WorkbenchTheme,
    has_workspace: bool,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let disabled = studio.scope != StudioScope::Global;
    let dis_reason = tr("syntax_studio.builtin_global_only_reason");
    let field_dis_reason = String::new();
    let mut stack = col().w_full().min_w(0.0).gap(10.0);

    if disabled {
        let l_sw = Rc::clone(lens);
        stack = stack
            .child(notice_banner(
                "syntax-studio-builtin-readonly-note",
                dis_reason.clone(),
                Tone::Warning,
                theme,
            ))
            .child(action_chip_tx(
                "syntax-studio-switch-global-for-builtin",
                tr("syntax_studio.switch_to_global"),
                Tone::Accent,
                false,
                false,
                theme,
                move |host: &mut S, _tx| {
                    l_sw(host).request_scope_switch(StudioScope::Global, has_workspace);
                },
            ));
    }

    if target == SyntaxStyleTarget::Paragraph {
        stack = stack.child(
            text(tr("syntax_studio.typography_stays_in_settings"))
                .key("syntax-studio-typography-pointer")
                .font(theme.detail)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
    }

    let weight_labels = [
        tr("settings.style_default"),
        "500".to_owned(),
        "600".to_owned(),
        "700".to_owned(),
    ];

    if let Some(i) = target.inline_ref(&studio.draft_global.styles) {
        let weight_idx = WEIGHT_VALUES
            .iter()
            .position(|&w| w == i.weight)
            .unwrap_or(0);
        stack = stack
            .child(color_editor_item(
                "studio-fg",
                tr("settings.style_text_color"),
                i.color.as_deref(),
                StyleColorSlot::Foreground,
                false,
                disabled,
                &dis_reason,
                studio,
                theme,
                lens,
                dispatch,
            ))
            .child(color_editor_item(
                "studio-bg",
                tr("settings.style_background"),
                i.background.as_deref(),
                StyleColorSlot::Background,
                false,
                disabled,
                &dis_reason,
                studio,
                theme,
                lens,
                dispatch,
            ))
            .child(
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
                    .child(super::view::choices_with_disabled(
                        "studio-builtin-weight",
                        tr("settings.style_weight"),
                        &weight_labels,
                        weight_idx,
                        false,
                        disabled,
                        theme,
                        {
                            let l = Rc::clone(lens);
                            let d = Rc::clone(dispatch);
                            move |host: &mut S, idx, tx| {
                                let w = WEIGHT_VALUES.get(idx).copied().flatten();
                                if l(host).update_styles(|s| {
                                    if let Some(inl) = target.inline_mut(s) {
                                        inl.weight = w;
                                    }
                                }) {
                                    d(host, StudioHostAction::PreviewChanged, Some(tx));
                                }
                            }
                        },
                    )),
            )
            .child(builtin_num_row(
                "studio-inline-scale",
                tr("settings.style_font_scale"),
                &studio.form.font_scale,
                Some(f64::from(i.font_scale.unwrap_or(1.0))),
                SPEC_INLINE_SCALE,
                disabled,
                &dis_reason,
                theme,
                lens,
                dispatch,
                |f| &mut f.font_scale,
                move |s, v| {
                    if let Some(inl) = target.inline_mut(s) {
                        inl.font_scale = v.map(|x| x as f32);
                    }
                },
            ))
            .child(builtin_num_row(
                "studio-inline-radius",
                tr("settings.style_radius"),
                &studio.form.radius,
                Some(f64::from(i.radius.unwrap_or(3.0))),
                SPEC_INLINE_RADIUS,
                disabled,
                &dis_reason,
                theme,
                lens,
                dispatch,
                |f| &mut f.radius,
                move |s, v| {
                    if let Some(inl) = target.inline_mut(s) {
                        inl.radius = v.map(|x| x as f32);
                    }
                },
            ))
            .child(boolean_item(
                SettingItemMeta::new("studio-inline-italic", tr("settings.style_italic"))
                    .disabled(disabled)
                    .disabled_reason(field_dis_reason.clone()),
                i.italic.unwrap_or(target == SyntaxStyleTarget::Emphasis),
                theme,
                {
                    let l = Rc::clone(lens);
                    let d = Rc::clone(dispatch);
                    let cur = i.italic.unwrap_or(target == SyntaxStyleTarget::Emphasis);
                    move |host: &mut S| {
                        if l(host).update_styles(|s| {
                            if let Some(inl) = target.inline_mut(s) {
                                inl.italic = Some(!cur);
                            }
                        }) {
                            d(host, StudioHostAction::PreviewChanged, None);
                        }
                    }
                },
            ))
            .child(boolean_item(
                SettingItemMeta::new(
                    "studio-inline-underline",
                    tr("syntax_studio.field_underline"),
                )
                .disabled(disabled)
                .disabled_reason(field_dis_reason.clone()),
                i.underline.unwrap_or(target == SyntaxStyleTarget::Link),
                theme,
                {
                    let l = Rc::clone(lens);
                    let d = Rc::clone(dispatch);
                    let cur = i.underline.unwrap_or(target == SyntaxStyleTarget::Link);
                    move |host: &mut S| {
                        if l(host).update_styles(|s| {
                            if let Some(inl) = target.inline_mut(s) {
                                inl.underline = Some(!cur);
                            }
                        }) {
                            d(host, StudioHostAction::PreviewChanged, None);
                        }
                    }
                },
            ));
    } else if let Some(b) = target.block_ref(&studio.draft_global.styles) {
        let (ds, dlh, dmt, dmb, dpx, dpy, dbl, dbb, dr) = builtin_block_defaults(target);
        let weight_idx = WEIGHT_VALUES
            .iter()
            .position(|&w| w == b.weight)
            .unwrap_or(0);
        stack = stack
            .child(color_editor_item(
                "studio-fg",
                tr("settings.style_text_color"),
                b.color.as_deref(),
                StyleColorSlot::Foreground,
                false,
                disabled,
                &dis_reason,
                studio,
                theme,
                lens,
                dispatch,
            ))
            .child(color_editor_item(
                "studio-bg",
                tr("settings.style_background"),
                b.background.as_deref(),
                StyleColorSlot::Background,
                false,
                disabled,
                &dis_reason,
                studio,
                theme,
                lens,
                dispatch,
            ))
            .child(color_editor_item(
                "studio-accent",
                tr("settings.style_accent_color"),
                b.accent_color.as_deref(),
                StyleColorSlot::Accent,
                false,
                disabled,
                &dis_reason,
                studio,
                theme,
                lens,
                dispatch,
            ))
            .child(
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
                    .child(super::view::choices_with_disabled(
                        "studio-builtin-weight",
                        tr("settings.style_weight"),
                        &weight_labels,
                        weight_idx,
                        false,
                        disabled,
                        theme,
                        {
                            let l = Rc::clone(lens);
                            let d = Rc::clone(dispatch);
                            move |host: &mut S, idx, tx| {
                                let w = WEIGHT_VALUES.get(idx).copied().flatten();
                                if l(host).update_styles(|s| {
                                    if let Some(blk) = target.block_mut(s) {
                                        blk.weight = w;
                                    }
                                }) {
                                    d(host, StudioHostAction::PreviewChanged, Some(tx));
                                }
                            }
                        },
                    )),
            )
            .child(builtin_num_row(
                "studio-block-scale",
                tr("settings.style_font_scale"),
                &studio.form.font_scale,
                Some(b.font_scale.map_or(ds, f64::from)),
                SPEC_BLOCK_SCALE,
                disabled,
                &dis_reason,
                theme,
                lens,
                dispatch,
                |f| &mut f.font_scale,
                move |s, v| {
                    if let Some(blk) = target.block_mut(s) {
                        blk.font_scale = v.map(|x| x as f32);
                    }
                },
            ))
            .child(builtin_num_row(
                "studio-block-lh",
                tr("settings.line_height"),
                &studio.form.line_height,
                Some(b.line_height.map_or(dlh, f64::from)),
                SPEC_BLOCK_LH,
                disabled,
                &dis_reason,
                theme,
                lens,
                dispatch,
                |f| &mut f.line_height,
                move |s, v| {
                    if let Some(blk) = target.block_mut(s) {
                        blk.line_height = v.map(|x| x as f32);
                    }
                },
            ));
        let l = Rc::clone(lens);
        stack = stack.child(action_chip_tx(
            "studio-spacing",
            format!(
                "{}  {}",
                if studio.spacing_open { "−" } else { "+" },
                tr("syntax_studio.spacing")
            ),
            Tone::Subtle,
            studio.spacing_open,
            false,
            theme,
            move |host: &mut S, _| {
                let st = l(host);
                st.spacing_open = !st.spacing_open;
            },
        ));
        if studio.spacing_open {
            stack = stack
                .child(builtin_num_row(
                    "studio-block-mt",
                    tr("settings.style_margin_top"),
                    &studio.form.margin_top,
                    Some(b.margin_top.map_or(dmt, f64::from)),
                    SPEC_BLOCK_MARGIN,
                    disabled,
                    &dis_reason,
                    theme,
                    lens,
                    dispatch,
                    |f| &mut f.margin_top,
                    move |s, v| {
                        if let Some(blk) = target.block_mut(s) {
                            blk.margin_top = v.map(|x| x as f32);
                        }
                    },
                ))
                .child(builtin_num_row(
                    "studio-block-mb",
                    tr("settings.style_margin_bottom"),
                    &studio.form.margin_bottom,
                    Some(b.margin_bottom.map_or(dmb, f64::from)),
                    SPEC_BLOCK_MARGIN,
                    disabled,
                    &dis_reason,
                    theme,
                    lens,
                    dispatch,
                    |f| &mut f.margin_bottom,
                    move |s, v| {
                        if let Some(blk) = target.block_mut(s) {
                            blk.margin_bottom = v.map(|x| x as f32);
                        }
                    },
                ))
                .child(builtin_num_row(
                    "studio-block-px",
                    tr("settings.style_padding_x"),
                    &studio.form.padding_x,
                    Some(b.padding_x.map_or(dpx, f64::from)),
                    SPEC_BLOCK_PADDING_X,
                    disabled,
                    &dis_reason,
                    theme,
                    lens,
                    dispatch,
                    |f| &mut f.padding_x,
                    move |s, v| {
                        if let Some(blk) = target.block_mut(s) {
                            blk.padding_x = v.map(|x| x as f32);
                        }
                    },
                ))
                .child(builtin_num_row(
                    "studio-block-py",
                    tr("settings.style_padding_y"),
                    &studio.form.padding_y,
                    Some(b.padding_y.map_or(dpy, f64::from)),
                    SPEC_BLOCK_PADDING_Y,
                    disabled,
                    &dis_reason,
                    theme,
                    lens,
                    dispatch,
                    |f| &mut f.padding_y,
                    move |s, v| {
                        if let Some(blk) = target.block_mut(s) {
                            blk.padding_y = v.map(|x| x as f32);
                        }
                    },
                ))
                .child(builtin_num_row(
                    "studio-block-bl",
                    tr("settings.style_border_left"),
                    &studio.form.border_left,
                    Some(b.border_left.map_or(dbl, f64::from)),
                    SPEC_BLOCK_BORDER_LEFT,
                    disabled,
                    &dis_reason,
                    theme,
                    lens,
                    dispatch,
                    |f| &mut f.border_left,
                    move |s, v| {
                        if let Some(blk) = target.block_mut(s) {
                            blk.border_left = v.map(|x| x as f32);
                        }
                    },
                ))
                .child(builtin_num_row(
                    "studio-block-bb",
                    tr("settings.style_border_bottom"),
                    &studio.form.border_bottom,
                    Some(b.border_bottom.map_or(dbb, f64::from)),
                    SPEC_BLOCK_BORDER_BOTTOM,
                    disabled,
                    &dis_reason,
                    theme,
                    lens,
                    dispatch,
                    |f| &mut f.border_bottom,
                    move |s, v| {
                        if let Some(blk) = target.block_mut(s) {
                            blk.border_bottom = v.map(|x| x as f32);
                        }
                    },
                ))
                .child(builtin_num_row(
                    "studio-block-radius",
                    tr("settings.style_radius"),
                    &studio.form.radius,
                    Some(b.radius.map_or(dr, f64::from)),
                    SPEC_BLOCK_RADIUS,
                    disabled,
                    &dis_reason,
                    theme,
                    lens,
                    dispatch,
                    |f| &mut f.radius,
                    move |s, v| {
                        if let Some(blk) = target.block_mut(s) {
                            blk.radius = v.map(|x| x as f32);
                        }
                    },
                ));
        }
    }
    let l_rst = Rc::clone(lens);
    let d_rst = Rc::clone(dispatch);
    let l_rst_all = Rc::clone(lens);
    let d_rst_all = Rc::clone(dispatch);
    stack.child(
        row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .gap(6.0)
            .pt(6.0)
            .child(action_chip_tx(
                "settings-style-reset-target",
                tr("settings.style_reset_one"),
                Tone::Subtle,
                false,
                disabled,
                theme,
                move |host: &mut S, tx| {
                    if l_rst(host).reset_selected_builtin_style() {
                        d_rst(host, StudioHostAction::PreviewChanged, Some(tx));
                    }
                },
            ))
            .child(action_chip_tx(
                "settings-style-reset-all",
                tr("settings.style_reset_all"),
                Tone::Subtle,
                false,
                disabled,
                theme,
                move |host: &mut S, tx| {
                    if l_rst_all(host).reset_all_builtin_styles() {
                        d_rst_all(host, StudioHostAction::PreviewChanged, Some(tx));
                    }
                },
            )),
    )
}

#[allow(clippy::too_many_arguments)]
fn builtin_num_row<S: 'static>(
    key: &'static str,
    title: String,
    state: &rune_kit::NumberFieldState,
    controlled: Option<f64>,
    spec: crate::setting_item::NumericSpec,
    disabled: bool,
    disabled_reason: &str,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
    field_fn: impl Fn(&mut super::model::StudioInspectorForm) -> &mut rune_kit::NumberFieldState
    + Clone
    + 'static,
    apply_fn: impl Fn(&mut pica_settings::SyntaxStylesSettings, Option<f64>) + Clone + 'static,
) -> El {
    let l_edit = Rc::clone(lens);
    let f_edit = field_fn;
    let l_chg = Rc::clone(lens);
    let d_chg = Rc::clone(dispatch);
    let a_chg = apply_fn.clone();
    let l_com = Rc::clone(lens);
    let d_com = Rc::clone(dispatch);
    let a_com = apply_fn.clone();
    let drag = Rc::clone(lens);
    let preview = Rc::clone(dispatch);
    let kit = theme.kit();
    let error = spec.live_error(state);
    let slider = rune_kit::Slider::new(
        format!("{key}-slider"),
        controlled.unwrap_or(spec.min) as f32,
    )
    .label(title.clone())
    .range(spec.min as f32..=spec.max as f32)
    .step(spec.step as f32)
    .keyboard_step(spec.step as f32)
    .hide_label()
    .fill()
    .disabled(disabled)
    .on_change_tx(move |host: &mut S, value, _, tx| {
        if drag(host).update_styles(|styles| apply_fn(styles, Some(f64::from(value)))) {
            preview(host, StudioHostAction::PreviewChanged, Some(tx));
        }
    })
    .build(&kit);
    let mut field = rune_kit::NumberField::new(state)
        .label(title.clone())
        .range(spec.min..=spec.max)
        .step(spec.step)
        .decimals(spec.decimals)
        .fixed_decimals(spec.fixed_decimals)
        .allow_empty(spec.allow_empty)
        .stepper(false)
        .width(None)
        .disabled(disabled)
        .invalid(error.is_some())
        .controlled_value(controlled)
        .on_edit(move |host: &mut S| f_edit(&mut l_edit(host).form))
        .on_change_tx(move |host: &mut S, val, tx| {
            if let Some(v) = val
                && l_chg(host).update_styles_live(|s| a_chg(s, Some(v)))
            {
                d_chg(host, StudioHostAction::PreviewChanged, Some(tx));
            }
        })
        .on_commit_tx(move |host: &mut S, val, tx| {
            if l_com(host).update_styles(|s| a_com(s, val)) {
                d_com(host, StudioHostAction::PreviewChanged, Some(tx));
            }
        });
    if let Some(unit) = spec.unit {
        field = field.suffix(unit);
    }
    if disabled {
        field = field.description(disabled_reason.to_owned());
    }
    col()
        .key(format!("{key}-row"))
        .w_full()
        .min_w(0.)
        .gap(3.)
        .child(
            row()
                .w_full()
                .min_w(0.)
                .gap(10.)
                .items_center()
                .child(
                    text(title)
                        .w(80.)
                        .font(theme.label_sm)
                        .color(if disabled {
                            theme.muted.alpha(0.65)
                        } else {
                            theme.ink
                        })
                        .wrap_anywhere(),
                )
                .child(row().min_w(0.).grow(1.).child(slider))
                .child(field.build(&kit).key(key).w(74.).shrink_by(0.)),
        )
        .children(error.map(|err| {
            text(err)
                .font(theme.caption)
                .color(theme.error)
                .wrap_anywhere()
        }))
}
