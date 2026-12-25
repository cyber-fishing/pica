//! Visual inspector forms for Custom Inline and Custom Block syntax rules,
//! built strictly from `#447` `setting_item::*` and `#516` `ui_kit::*`.

use std::rc::Rc;

use pica_markdown::{ConflictKind, SyntaxCheckReport};
use pica_settings::InlineExportStrategySetting;
use rune::{El, col, row};

use super::draft::SyntaxStudioState;
use super::inspector::color_editor_item;
use super::model::{SPEC_CUSTOM_INLINE_RADIUS, SPEC_CUSTOM_INLINE_SCALE, StudioScope};
use super::view::{StudioDispatch, StudioHostAction, StudioLens};
use crate::i18n::tr;
use crate::setting_item::{
    RadioOption, SettingItemMeta, TextItemOptions, boolean_item, number_item, radio_list_item,
    text_item,
};
use crate::style_customizer::StyleColorSlot;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip_tx, notice_banner};

const INLINE_EXPORTS: [InlineExportStrategySetting; 5] = [
    InlineExportStrategySetting::PlainText,
    InlineExportStrategySetting::Bold,
    InlineExportStrategySetting::Italic,
    InlineExportStrategySetting::Code,
    InlineExportStrategySetting::Brackets,
];

/// Renders the Visual inspector for a selected Custom Inline rule.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(super) fn custom_inline_inspector<S: 'static>(
    studio: &SyntaxStudioState,
    rule_id: &str,
    fallback_idx: usize,
    report: &SyntaxCheckReport,
    theme: WorkbenchTheme,
    has_workspace: bool,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let Some(rule) = studio.resolve_inline_rule(rule_id, fallback_idx) else {
        return notice_banner(
            "syntax-studio-missing-rule",
            tr("syntax_studio.select_item_hint"),
            Tone::Subtle,
            theme,
        );
    };
    let editable = studio
        .editable_inline_index(rule_id, fallback_idx)
        .is_some();
    let dis_reason = String::new();
    let color_tooltip = scope_readonly_reason(studio.scope);

    let mut stack = col().w_full().min_w(0.0).gap(10.0);
    stack = stack.child(rule_scope_action_bar(
        true,
        &rule.id,
        editable,
        studio.scope,
        has_workspace,
        theme,
        lens,
        dispatch,
    ));

    let rule_conflicts: Vec<_> = report
        .conflicts
        .iter()
        .filter(|c| c.rule_id.eq_ignore_ascii_case(&rule.id))
        .collect();
    if let Some(first) = rule_conflicts.first() {
        stack = stack.child(
            notice_banner(
                "syntax-studio-rule-conflict",
                first.reason.clone(),
                Tone::Danger,
                theme,
            )
            .role("alert"),
        );
    }

    let id_err = rule_conflicts
        .iter()
        .find(|c| {
            c.kind == ConflictKind::InvalidPattern
                && (c.reason.to_ascii_lowercase().contains("id")
                    || c.reason.contains("标识符")
                    || c.reason.contains("重复"))
        })
        .map(|c| c.reason.clone());
    let delim_err = rule_conflicts
        .iter()
        .find(|c| {
            matches!(
                c.kind,
                ConflictKind::BuiltinMarkdownConflict | ConflictKind::InterRuleConflict
            )
        })
        .map(|c| c.reason.clone());
    let regex_err = rule_conflicts
        .iter()
        .find(|c| {
            matches!(
                c.kind,
                ConflictKind::EmptyMatch
                    | ConflictKind::UnboundedGreedy
                    | ConflictKind::PerformanceBudgetExceeded
            ) || (c.kind == ConflictKind::InvalidPattern && id_err.is_none())
        })
        .map(|c| c.reason.clone());

    let enabled = rule.enabled;
    let bold_on = rule.bold.unwrap_or(false);
    let italic_on = rule.italic.unwrap_or(false);
    let export_idx = INLINE_EXPORTS
        .iter()
        .position(|&s| s == rule.export)
        .unwrap_or(0);

    let export_options = vec![
        RadioOption {
            label: tr("syntax_studio.export_inline_plain"),
            description: None,
            disabled: false,
        },
        RadioOption {
            label: tr("syntax_studio.export_inline_bold"),
            description: None,
            disabled: false,
        },
        RadioOption {
            label: tr("syntax_studio.export_inline_italic"),
            description: None,
            disabled: false,
        },
        RadioOption {
            label: tr("syntax_studio.export_inline_code"),
            description: None,
            disabled: false,
        },
        RadioOption {
            label: tr("syntax_studio.export_inline_brackets"),
            description: None,
            disabled: false,
        },
    ];

    stack
        .child(boolean_item(
            SettingItemMeta::new("studio-custom-enabled", tr("syntax_studio.field_enabled"))
                .disabled(!editable)
                .disabled_reason(dis_reason.clone()),
            enabled,
            theme,
            {
                let l = Rc::clone(lens);
                let d = Rc::clone(dispatch);
                move |host: &mut S| {
                    if l(host).mutate_selected_inline(|r| r.enabled = !enabled) {
                        d(host, StudioHostAction::PreviewChanged, None);
                    }
                }
            },
        ))
        .child(custom_text_row(
            "studio-custom-id",
            tr("syntax_studio.field_id"),
            &studio.form.rule_id,
            "focus-tag",
            !editable,
            &dis_reason,
            id_err,
            theme,
            lens,
            dispatch,
            |f| &mut f.rule_id,
        ))
        .child(custom_text_row(
            "studio-custom-name",
            tr("syntax_studio.field_name"),
            &studio.form.rule_name,
            "Focus Tag",
            !editable,
            &dis_reason,
            None,
            theme,
            lens,
            dispatch,
            |f| &mut f.rule_name,
        ))
        .child(custom_text_row(
            "studio-inline-start",
            tr("syntax_studio.field_start_delim"),
            &studio.form.inline_start,
            "@@",
            !editable,
            &dis_reason,
            delim_err,
            theme,
            lens,
            dispatch,
            |f| &mut f.inline_start,
        ))
        .child(custom_text_row(
            "studio-inline-end",
            tr("syntax_studio.field_end_delim"),
            &studio.form.inline_end,
            "@@",
            !editable,
            &dis_reason,
            None,
            theme,
            lens,
            dispatch,
            |f| &mut f.inline_end,
        ))
        .child(custom_text_row(
            "studio-inline-pattern",
            tr("syntax_studio.field_pattern"),
            &studio.form.inline_pattern,
            r"#[a-zA-Z0-9_-]+",
            !editable,
            &dis_reason,
            regex_err,
            theme,
            lens,
            dispatch,
            |f| &mut f.inline_pattern,
        ))
        .child(custom_text_row(
            "studio-inline-icon",
            tr("syntax_studio.field_icon_prefix"),
            &studio.form.inline_icon,
            "★ ",
            !editable,
            &dis_reason,
            None,
            theme,
            lens,
            dispatch,
            |f| &mut f.inline_icon,
        ))
        .child(color_editor_item(
            "studio-custom-fg",
            tr("settings.style_text_color"),
            rule.color.as_deref(),
            StyleColorSlot::Foreground,
            false,
            !editable,
            &color_tooltip,
            studio,
            theme,
            lens,
            dispatch,
        ))
        .child(color_editor_item(
            "studio-custom-bg",
            tr("settings.style_background"),
            rule.background.as_deref(),
            StyleColorSlot::Background,
            false,
            !editable,
            &color_tooltip,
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
            &dis_reason,
            theme,
            lens,
            dispatch,
            |f| &mut f.font_scale,
            |r, v| r.font_scale = v.map(|x| x as f32),
        ))
        .child(custom_inline_num_row(
            "studio-custom-inline-radius",
            tr("settings.style_radius"),
            &studio.form.radius,
            Some(f64::from(rule.border_radius.unwrap_or(4.0))),
            SPEC_CUSTOM_INLINE_RADIUS,
            !editable,
            &dis_reason,
            theme,
            lens,
            dispatch,
            |f| &mut f.radius,
            |r, v| r.border_radius = v.map(|x| x as f32),
        ))
        .child(boolean_item(
            SettingItemMeta::new("studio-custom-inline-bold", tr("syntax_studio.field_bold"))
                .disabled(!editable)
                .disabled_reason(dis_reason.clone()),
            bold_on,
            theme,
            {
                let l = Rc::clone(lens);
                let d = Rc::clone(dispatch);
                move |host: &mut S| {
                    if l(host).mutate_selected_inline(|r| r.bold = Some(!bold_on)) {
                        d(host, StudioHostAction::PreviewChanged, None);
                    }
                }
            },
        ))
        .child(boolean_item(
            SettingItemMeta::new("studio-custom-inline-italic", tr("settings.style_italic"))
                .disabled(!editable)
                .disabled_reason(dis_reason.clone()),
            italic_on,
            theme,
            {
                let l = Rc::clone(lens);
                let d = Rc::clone(dispatch);
                move |host: &mut S| {
                    if l(host).mutate_selected_inline(|r| r.italic = Some(!italic_on)) {
                        d(host, StudioHostAction::PreviewChanged, None);
                    }
                }
            },
        ))
        .child(radio_list_item(
            SettingItemMeta::new(
                "studio-custom-inline-export",
                tr("syntax_studio.field_export_strategy"),
            )
            .stacked()
            .disabled(!editable)
            .disabled_reason(dis_reason),
            &export_options,
            Some(export_idx),
            theme,
            {
                let l = Rc::clone(lens);
                let d = Rc::clone(dispatch);
                move |host: &mut S, idx| {
                    if let Some(&strategy) = INLINE_EXPORTS.get(idx)
                        && l(host).set_custom_inline_export(strategy)
                    {
                        d(host, StudioHostAction::PreviewChanged, None);
                    }
                }
            },
        ))
}

pub(super) fn scope_readonly_reason(scope: StudioScope) -> String {
    match scope {
        StudioScope::Workspace => tr("syntax_studio.global_rule_readonly_in_workspace"),
        StudioScope::Global => tr("syntax_studio.workspace_rule_readonly_in_global"),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn rule_scope_action_bar<S: 'static>(
    is_inline: bool,
    rule_id: &str,
    editable: bool,
    scope: StudioScope,
    has_workspace: bool,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let mut actions = row().w_full().min_w(0.0).flex_wrap().gap(6.0);
    let is_builtin = !is_inline && SyntaxStudioState::is_builtin_endogenous_block(rule_id);
    if editable {
        let l_dup = Rc::clone(lens);
        let d_dup = Rc::clone(dispatch);
        let l_del = Rc::clone(lens);
        let d_del = Rc::clone(dispatch);
        let del_id = rule_id.to_owned();
        actions = actions
            .child(action_chip_tx(
                "syntax-studio-duplicate-rule",
                tr("syntax_studio.duplicate_rule"),
                Tone::Subtle,
                false,
                false,
                theme,
                move |host: &mut S, tx| {
                    if l_dup(host).duplicate_selected_custom_rule() {
                        d_dup(host, StudioHostAction::PreviewChanged, Some(tx));
                    }
                },
            ))
            .child(action_chip_tx(
                "syntax-studio-delete-selected-rule",
                if is_builtin {
                    tr("syntax_studio.reset_builtin")
                } else {
                    tr("syntax_studio.delete_rule")
                },
                if is_builtin {
                    Tone::Subtle
                } else {
                    Tone::Danger
                },
                false,
                false,
                theme,
                move |host: &mut S, tx| {
                    if l_del(host).delete_custom_rule_by_id(is_inline, &del_id) {
                        d_del(host, StudioHostAction::PreviewChanged, Some(tx));
                    }
                },
            ));
        return actions;
    }

    if is_builtin {
        let l_cust = Rc::clone(lens);
        let d_cust = Rc::clone(dispatch);
        let cust_id = rule_id.to_owned();
        return col()
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .child(notice_banner(
                "syntax-studio-builtin-rule-note",
                tr("syntax_studio.builtin_rule_hint"),
                Tone::Subtle,
                theme,
            ))
            .child(action_chip_tx(
                "syntax-studio-customize-builtin",
                tr("syntax_studio.customize_builtin"),
                Tone::Accent,
                false,
                false,
                theme,
                move |host: &mut S, tx| {
                    if l_cust(host).customize_builtin_block(&cust_id) {
                        d_cust(host, StudioHostAction::PreviewChanged, Some(tx));
                    }
                },
            ));
    }

    let mut wrap = col().w_full().min_w(0.0).gap(6.0).child(notice_banner(
        "syntax-studio-rule-readonly-note",
        scope_readonly_reason(scope),
        Tone::Warning,
        theme,
    ));

    if scope == StudioScope::Workspace {
        let l_ov = Rc::clone(lens);
        let d_ov = Rc::clone(dispatch);
        wrap = wrap.child(action_chip_tx(
            "syntax-studio-override-in-workspace",
            tr("syntax_studio.override_in_workspace"),
            Tone::Accent,
            false,
            !has_workspace,
            theme,
            move |host: &mut S, tx| {
                if l_ov(host).override_selected_in_workspace(has_workspace) {
                    d_ov(host, StudioHostAction::PreviewChanged, Some(tx));
                }
            },
        ));
    } else if has_workspace {
        let l_sw = Rc::clone(lens);
        wrap = wrap.child(action_chip_tx(
            "syntax-studio-switch-workspace-for-rule",
            tr("syntax_studio.switch_to_workspace"),
            Tone::Accent,
            false,
            false,
            theme,
            move |host: &mut S, _tx| {
                l_sw(host).request_scope_switch(StudioScope::Workspace, has_workspace);
            },
        ));
    }

    wrap
}

#[allow(clippy::too_many_arguments)]
pub(super) fn custom_text_row<S: 'static>(
    key: &'static str,
    title: String,
    value: &rune::TextEdit,
    placeholder: &str,
    disabled: bool,
    disabled_reason: &str,
    error: Option<String>,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
    field_fn: impl Fn(&mut super::model::StudioInspectorForm) -> &mut rune::TextEdit + 'static,
) -> El {
    let l_edit = Rc::clone(lens);
    let l_chg = Rc::clone(lens);
    let d_chg = Rc::clone(dispatch);
    text_item(
        SettingItemMeta::new(key, title)
            .stacked()
            .disabled(disabled)
            .disabled_reason(disabled_reason.to_owned())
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

#[allow(clippy::too_many_arguments)]
fn custom_inline_num_row<S: 'static>(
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
    + 'static,
    apply_fn: impl Fn(&mut pica_markdown::CustomInlineRule, Option<f64>) + Clone + 'static,
) -> El {
    let l_edit = Rc::clone(lens);
    let l_chg = Rc::clone(lens);
    let d_chg = Rc::clone(dispatch);
    let a_chg = apply_fn.clone();
    let l_com = Rc::clone(lens);
    let d_com = Rc::clone(dispatch);
    number_item(
        SettingItemMeta::new(key, title)
            .disabled(disabled)
            .disabled_reason(disabled_reason.to_owned()),
        state,
        controlled,
        spec,
        theme,
        move |host: &mut S| field_fn(&mut l_edit(host).form),
        move |host: &mut S, val, tx| {
            if let Some(v) = val
                && l_chg(host).mutate_selected_inline(|r| a_chg(r, Some(v)))
            {
                d_chg(host, StudioHostAction::PreviewChanged, Some(tx));
            }
        },
        move |host: &mut S, val, tx| {
            if l_com(host).mutate_selected_inline(|r| apply_fn(r, val)) {
                d_com(host, StudioHostAction::PreviewChanged, Some(tx));
            }
        },
    )
}
