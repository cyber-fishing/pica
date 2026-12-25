//! Typography and Container building blocks for Syntax Studio (`#627`):
//! 1. `typography_block_*` — color, weight, font scale, line height, bold/italic/underline.
//! 2. `container_block_*` — background, border/accent, radius, padding, margin, max width.

use std::rc::Rc;

use pica_markdown::{CustomBlockRule, CustomInlineRule};
use rune::{El, col};

use super::draft::SyntaxStudioState;
use super::form_controls::{
    block_section, builtin_num_row, color_slot_control, custom_block_num_row,
    custom_inline_num_row, weight_row,
};
use super::model::{
    SPEC_BLOCK_BORDER_BOTTOM, SPEC_BLOCK_BORDER_LEFT, SPEC_BLOCK_LH, SPEC_BLOCK_MARGIN,
    SPEC_BLOCK_PADDING_X, SPEC_BLOCK_PADDING_Y, SPEC_BLOCK_RADIUS, SPEC_BLOCK_SCALE,
    SPEC_CUSTOM_BLOCK_MARGIN_Y, SPEC_CUSTOM_BLOCK_MAX_WIDTH, SPEC_CUSTOM_BLOCK_PADDING_X,
    SPEC_CUSTOM_BLOCK_PADDING_Y, SPEC_CUSTOM_BLOCK_RADIUS, SPEC_CUSTOM_INLINE_RADIUS,
    SPEC_CUSTOM_INLINE_SCALE, SPEC_INLINE_RADIUS, SPEC_INLINE_SCALE, StudioInspectorForm,
    builtin_block_defaults,
};
use super::view::{StudioDispatch, StudioHostAction, StudioLens};
use crate::i18n::tr;
use crate::setting_item::{SettingItemMeta, boolean_item};
use crate::style_customizer::{StyleColorSlot, SyntaxStyleTarget};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip_tx};

type BuiltinSpacingRow = (
    &'static str,
    &'static str,
    fn(&StudioInspectorForm) -> &rune_kit::NumberFieldState,
    fn(&mut StudioInspectorForm) -> &mut rune_kit::NumberFieldState,
    fn(&pica_settings::BlockStyleOverride) -> Option<f32>,
    fn(&mut pica_settings::BlockStyleOverride, Option<f32>),
    crate::setting_item::NumericSpec,
    f64,
);

type CustomBlockNumRow = (
    &'static str,
    &'static str,
    fn(&StudioInspectorForm) -> &rune_kit::NumberFieldState,
    fn(&mut StudioInspectorForm) -> &mut rune_kit::NumberFieldState,
    fn(&CustomBlockRule) -> Option<f32>,
    fn(&mut CustomBlockRule, Option<f32>),
    crate::setting_item::NumericSpec,
    Option<f64>,
);

/// Block 1: Typography controls (built-in styles).
#[allow(clippy::too_many_arguments)]
pub(super) fn typography_block_builtin<S: 'static>(
    studio: &SyntaxStudioState,
    target: SyntaxStyleTarget,
    disabled: bool,
    dis_reason: &str,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let mut stack = col().w_full().min_w(0.0).gap(10.0);
    if let Some(i) = target.inline_ref(&studio.draft_global.styles) {
        let cur_italic = i.italic.unwrap_or(target == SyntaxStyleTarget::Emphasis);
        let cur_ul = i.underline.unwrap_or(target == SyntaxStyleTarget::Link);
        let (l_it, d_it) = (Rc::clone(lens), Rc::clone(dispatch));
        let (l_ul, d_ul) = (Rc::clone(lens), Rc::clone(dispatch));
        stack = stack
            .child(color_slot_control(
                "studio-fg",
                tr("settings.style_text_color"),
                i.color.as_deref(),
                StyleColorSlot::Foreground,
                false,
                false,
                disabled,
                dis_reason,
                studio,
                theme,
                lens,
                dispatch,
            ))
            .child(weight_row(
                target, i.weight, disabled, theme, lens, dispatch,
            ))
            .child(builtin_num_row(
                "studio-inline-scale",
                tr("settings.style_font_scale"),
                &studio.form.font_scale,
                Some(f64::from(i.font_scale.unwrap_or(1.0))),
                SPEC_INLINE_SCALE,
                disabled,
                dis_reason,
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
            .child(boolean_item(
                SettingItemMeta::new("studio-inline-italic", tr("settings.style_italic"))
                    .disabled(disabled),
                cur_italic,
                theme,
                move |host: &mut S| {
                    if l_it(host).update_styles(|s| {
                        if let Some(inl) = target.inline_mut(s) {
                            inl.italic = Some(!cur_italic);
                        }
                    }) {
                        d_it(host, StudioHostAction::PreviewChanged, None);
                    }
                },
            ))
            .child(boolean_item(
                SettingItemMeta::new(
                    "studio-inline-underline",
                    tr("syntax_studio.field_underline"),
                )
                .disabled(disabled),
                cur_ul,
                theme,
                move |host: &mut S| {
                    if l_ul(host).update_styles(|s| {
                        if let Some(inl) = target.inline_mut(s) {
                            inl.underline = Some(!cur_ul);
                        }
                    }) {
                        d_ul(host, StudioHostAction::PreviewChanged, None);
                    }
                },
            ));
    } else if let Some(b) = target.block_ref(&studio.draft_global.styles) {
        let (ds, dlh, ..) = builtin_block_defaults(target);
        stack = stack
            .child(color_slot_control(
                "studio-fg",
                tr("settings.style_text_color"),
                b.color.as_deref(),
                StyleColorSlot::Foreground,
                false,
                false,
                disabled,
                dis_reason,
                studio,
                theme,
                lens,
                dispatch,
            ))
            .child(weight_row(
                target, b.weight, disabled, theme, lens, dispatch,
            ))
            .child(builtin_num_row(
                "studio-block-scale",
                tr("settings.style_font_scale"),
                &studio.form.font_scale,
                Some(b.font_scale.map_or(ds, f64::from)),
                SPEC_BLOCK_SCALE,
                disabled,
                dis_reason,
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
                dis_reason,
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
    }
    block_section(
        "studio-block-typography",
        tr("syntax_studio.group_typography"),
        stack,
        theme,
    )
}

/// Block 1: Typography controls (custom inline rules).
#[allow(clippy::too_many_arguments)]
pub(super) fn typography_block_custom_inline<S: 'static>(
    studio: &SyntaxStudioState,
    rule: &CustomInlineRule,
    editable: bool,
    color_tooltip: &str,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let bold_on = rule.bold.unwrap_or(false);
    let italic_on = rule.italic.unwrap_or(false);
    let (l_b, d_b) = (Rc::clone(lens), Rc::clone(dispatch));
    let (l_i, d_i) = (Rc::clone(lens), Rc::clone(dispatch));
    let stack = col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(color_slot_control(
            "studio-custom-fg",
            tr("settings.style_text_color"),
            rule.color.as_deref(),
            StyleColorSlot::Foreground,
            false,
            false,
            !editable,
            color_tooltip,
            studio,
            theme,
            lens,
            dispatch,
        ))
        .child(custom_inline_num_row(
            "studio-custom-inline-scale",
            tr("settings.style_font_scale"),
            &studio.form.font_scale,
            Some(f64::from(rule.font_scale.unwrap_or(1.0))),
            SPEC_CUSTOM_INLINE_SCALE,
            !editable,
            theme,
            lens,
            dispatch,
            |f| &mut f.font_scale,
            |r, v| r.font_scale = v.map(|x| x as f32),
        ))
        .child(boolean_item(
            SettingItemMeta::new("studio-custom-inline-bold", tr("syntax_studio.field_bold"))
                .disabled(!editable),
            bold_on,
            theme,
            move |host: &mut S| {
                if l_b(host).mutate_selected_inline(|r| r.bold = Some(!bold_on)) {
                    d_b(host, StudioHostAction::PreviewChanged, None);
                }
            },
        ))
        .child(boolean_item(
            SettingItemMeta::new("studio-custom-inline-italic", tr("settings.style_italic"))
                .disabled(!editable),
            italic_on,
            theme,
            move |host: &mut S| {
                if l_i(host).mutate_selected_inline(|r| r.italic = Some(!italic_on)) {
                    d_i(host, StudioHostAction::PreviewChanged, None);
                }
            },
        ));
    block_section(
        "studio-block-typography",
        tr("syntax_studio.group_typography"),
        stack,
        theme,
    )
}

/// Block 2: Container controls (built-in styles).
#[allow(clippy::too_many_arguments)]
pub(super) fn container_block_builtin<S: 'static>(
    studio: &SyntaxStudioState,
    target: SyntaxStyleTarget,
    disabled: bool,
    dis_reason: &str,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let mut stack = col().w_full().min_w(0.0).gap(10.0);
    if let Some(i) = target.inline_ref(&studio.draft_global.styles) {
        stack = stack
            .child(color_slot_control(
                "studio-bg",
                tr("settings.style_background"),
                i.background.as_deref(),
                StyleColorSlot::Background,
                false,
                true,
                disabled,
                dis_reason,
                studio,
                theme,
                lens,
                dispatch,
            ))
            .child(builtin_num_row(
                "studio-inline-radius",
                tr("settings.style_radius"),
                &studio.form.radius,
                Some(f64::from(i.radius.unwrap_or(3.0))),
                SPEC_INLINE_RADIUS,
                disabled,
                dis_reason,
                theme,
                lens,
                dispatch,
                |f| &mut f.radius,
                move |s, v| {
                    if let Some(inl) = target.inline_mut(s) {
                        inl.radius = v.map(|x| x as f32);
                    }
                },
            ));
    } else if let Some(b) = target.block_ref(&studio.draft_global.styles) {
        let (_, _, dmt, dmb, dpx, dpy, dbl, dbb, dr) = builtin_block_defaults(target);
        let l_sp = Rc::clone(lens);
        stack = stack
            .child(color_slot_control(
                "studio-bg",
                tr("settings.style_background"),
                b.background.as_deref(),
                StyleColorSlot::Background,
                false,
                false,
                disabled,
                dis_reason,
                studio,
                theme,
                lens,
                dispatch,
            ))
            .child(color_slot_control(
                "studio-accent",
                tr("settings.style_accent_color"),
                b.accent_color.as_deref(),
                StyleColorSlot::Accent,
                false,
                true,
                disabled,
                dis_reason,
                studio,
                theme,
                lens,
                dispatch,
            ))
            .child(action_chip_tx(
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
                    let st = l_sp(host);
                    st.spacing_open = !st.spacing_open;
                },
            ));
        if studio.spacing_open {
            let rows: [BuiltinSpacingRow; 7] = [
                (
                    "studio-block-mt",
                    "settings.style_margin_top",
                    |f| &f.margin_top,
                    |f| &mut f.margin_top,
                    |s| s.margin_top,
                    |s, v| s.margin_top = v,
                    SPEC_BLOCK_MARGIN,
                    dmt,
                ),
                (
                    "studio-block-mb",
                    "settings.style_margin_bottom",
                    |f| &f.margin_bottom,
                    |f| &mut f.margin_bottom,
                    |s| s.margin_bottom,
                    |s, v| s.margin_bottom = v,
                    SPEC_BLOCK_MARGIN,
                    dmb,
                ),
                (
                    "studio-block-px",
                    "settings.style_padding_x",
                    |f| &f.padding_x,
                    |f| &mut f.padding_x,
                    |s| s.padding_x,
                    |s, v| s.padding_x = v,
                    SPEC_BLOCK_PADDING_X,
                    dpx,
                ),
                (
                    "studio-block-py",
                    "settings.style_padding_y",
                    |f| &f.padding_y,
                    |f| &mut f.padding_y,
                    |s| s.padding_y,
                    |s, v| s.padding_y = v,
                    SPEC_BLOCK_PADDING_Y,
                    dpy,
                ),
                (
                    "studio-block-bl",
                    "settings.style_border_left",
                    |f| &f.border_left,
                    |f| &mut f.border_left,
                    |s| s.border_left,
                    |s, v| s.border_left = v,
                    SPEC_BLOCK_BORDER_LEFT,
                    dbl,
                ),
                (
                    "studio-block-bb",
                    "settings.style_border_bottom",
                    |f| &f.border_bottom,
                    |f| &mut f.border_bottom,
                    |s| s.border_bottom,
                    |s, v| s.border_bottom = v,
                    SPEC_BLOCK_BORDER_BOTTOM,
                    dbb,
                ),
                (
                    "studio-block-radius",
                    "settings.style_radius",
                    |f| &f.radius,
                    |f| &mut f.radius,
                    |s| s.radius,
                    |s, v| s.radius = v,
                    SPEC_BLOCK_RADIUS,
                    dr,
                ),
            ];
            for (key, label_key, get_state, mut_state, get_val, set_val, spec, default_val) in rows
            {
                stack = stack.child(builtin_num_row(
                    key,
                    tr(label_key),
                    get_state(&studio.form),
                    Some(get_val(b).map_or(default_val, f64::from)),
                    spec,
                    disabled,
                    dis_reason,
                    theme,
                    lens,
                    dispatch,
                    mut_state,
                    move |s, v| {
                        if let Some(blk) = target.block_mut(s) {
                            set_val(blk, v.map(|x| x as f32));
                        }
                    },
                ));
            }
        }
    }
    block_section(
        "studio-block-container",
        tr("syntax_studio.group_container"),
        stack,
        theme,
    )
}

/// Block 2: Container controls (custom inline rules).
#[allow(clippy::too_many_arguments)]
pub(super) fn container_block_custom_inline<S: 'static>(
    studio: &SyntaxStudioState,
    rule: &CustomInlineRule,
    editable: bool,
    color_tooltip: &str,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let stack = col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(color_slot_control(
            "studio-custom-bg",
            tr("settings.style_background"),
            rule.background.as_deref(),
            StyleColorSlot::Background,
            false,
            true,
            !editable,
            color_tooltip,
            studio,
            theme,
            lens,
            dispatch,
        ))
        .child(custom_inline_num_row(
            "studio-custom-inline-radius",
            tr("settings.style_radius"),
            &studio.form.radius,
            Some(f64::from(rule.border_radius.unwrap_or(4.0))),
            SPEC_CUSTOM_INLINE_RADIUS,
            !editable,
            theme,
            lens,
            dispatch,
            |f| &mut f.radius,
            |r, v| r.border_radius = v.map(|x| x as f32),
        ));
    block_section(
        "studio-block-container",
        tr("syntax_studio.group_container"),
        stack,
        theme,
    )
}

/// Block 2: Container controls (custom block rules).
#[allow(clippy::too_many_arguments)]
pub(super) fn container_block_custom_block<S: 'static>(
    studio: &SyntaxStudioState,
    rule: &CustomBlockRule,
    editable: bool,
    color_tooltip: &str,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let top_bar = rule.top_bar.unwrap_or(false);
    let (l_tb, d_tb) = (Rc::clone(lens), Rc::clone(dispatch));
    let mut stack = col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(color_slot_control(
            "studio-custom-bg",
            tr("settings.style_background"),
            rule.background.as_deref(),
            StyleColorSlot::Background,
            false,
            false,
            !editable,
            color_tooltip,
            studio,
            theme,
            lens,
            dispatch,
        ))
        .child(color_slot_control(
            "studio-custom-border",
            tr("syntax_studio.field_border_color"),
            rule.border_color.as_deref(),
            StyleColorSlot::Foreground,
            true,
            false,
            !editable,
            color_tooltip,
            studio,
            theme,
            lens,
            dispatch,
        ))
        .child(color_slot_control(
            "studio-custom-accent",
            tr("settings.style_accent_color"),
            rule.accent_bar_color.as_deref(),
            StyleColorSlot::Accent,
            false,
            true,
            !editable,
            color_tooltip,
            studio,
            theme,
            lens,
            dispatch,
        ))
        .child(boolean_item(
            SettingItemMeta::new("studio-custom-top-bar", tr("syntax_studio.field_top_bar"))
                .disabled(!editable),
            top_bar,
            theme,
            move |host: &mut S| {
                if l_tb(host).mutate_selected_block(|r| r.top_bar = Some(!top_bar)) {
                    d_tb(host, StudioHostAction::PreviewChanged, None);
                }
            },
        ));
    let rows: [CustomBlockNumRow; 5] = [
        (
            "studio-custom-block-radius",
            "settings.style_radius",
            |f| &f.radius,
            |f| &mut f.radius,
            |r| r.border_radius,
            |r, v| r.border_radius = v,
            SPEC_CUSTOM_BLOCK_RADIUS,
            Some(8.0),
        ),
        (
            "studio-custom-block-px",
            "settings.style_padding_x",
            |f| &f.padding_x,
            |f| &mut f.padding_x,
            |r| r.padding_x,
            |r, v| r.padding_x = v,
            SPEC_CUSTOM_BLOCK_PADDING_X,
            Some(16.0),
        ),
        (
            "studio-custom-block-py",
            "settings.style_padding_y",
            |f| &f.padding_y,
            |f| &mut f.padding_y,
            |r| r.padding_y,
            |r, v| r.padding_y = v,
            SPEC_CUSTOM_BLOCK_PADDING_Y,
            Some(12.0),
        ),
        (
            "studio-custom-block-margin",
            "syntax_studio.field_margin_y",
            |f| &f.margin_top,
            |f| &mut f.margin_top,
            |r| r.margin_y,
            |r, v| r.margin_y = v,
            SPEC_CUSTOM_BLOCK_MARGIN_Y,
            Some(10.0),
        ),
        (
            "studio-custom-block-max-w",
            "syntax_studio.field_max_width",
            |f| &f.block_max_width,
            |f| &mut f.block_max_width,
            |r| r.max_width,
            |r, v| r.max_width = v,
            SPEC_CUSTOM_BLOCK_MAX_WIDTH,
            None,
        ),
    ];
    for (key, label_key, get_state, mut_state, get_val, set_val, spec, default_val) in rows {
        stack = stack.child(custom_block_num_row(
            key,
            tr(label_key),
            get_state(&studio.form),
            get_val(rule).map(f64::from).or(default_val),
            spec,
            !editable,
            theme,
            lens,
            dispatch,
            mut_state,
            move |r, v| set_val(r, v.map(|x| x as f32)),
        ));
    }
    block_section(
        "studio-block-container",
        tr("syntax_studio.group_container"),
        stack,
        theme,
    )
}
