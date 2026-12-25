//! Visual inspector form for Custom Block syntax rules (`:::fold`, `:::card`,
//! `:::columns`, single-line directives), built strictly from `#447`
//! `setting_item::*` and `#516` `ui_kit::*`.

use std::rc::Rc;

use pica_markdown::{ConflictKind, CustomBlockKind, SyntaxCheckReport};
use pica_settings::BlockExportStrategySetting;
use rune::{El, col};

use super::draft::SyntaxStudioState;
use super::inspector::color_editor_item;
use super::inspector_custom::{custom_text_row, rule_scope_action_bar, scope_readonly_reason};
use super::model::{
    SPEC_CUSTOM_BLOCK_COLUMNS, SPEC_CUSTOM_BLOCK_MARGIN_Y, SPEC_CUSTOM_BLOCK_MAX_WIDTH,
    SPEC_CUSTOM_BLOCK_PADDING_X, SPEC_CUSTOM_BLOCK_PADDING_Y, SPEC_CUSTOM_BLOCK_RADIUS,
};
use super::view::{StudioDispatch, StudioHostAction, StudioLens};
use crate::i18n::tr;
use crate::setting_item::{
    RadioOption, SettingItemMeta, boolean_item, number_item, radio_list_item, segmented_item,
};
use crate::style_customizer::StyleColorSlot;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, notice_banner};

const BLOCK_EXPORTS: [BlockExportStrategySetting; 4] = [
    BlockExportStrategySetting::Blockquote,
    BlockExportStrategySetting::TitledSection,
    BlockExportStrategySetting::PlainBody,
    BlockExportStrategySetting::HtmlDetails,
];

/// Renders the Visual inspector for a selected Custom Block rule.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(super) fn custom_block_inspector<S: 'static>(
    studio: &SyntaxStudioState,
    rule_id: &str,
    fallback_idx: usize,
    report: &SyntaxCheckReport,
    theme: WorkbenchTheme,
    has_workspace: bool,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let Some(rule) = studio.resolve_block_rule(rule_id, fallback_idx) else {
        return notice_banner(
            "syntax-studio-missing-rule",
            tr("syntax_studio.select_item_hint"),
            Tone::Subtle,
            theme,
        );
    };
    let editable = studio.editable_block_index(rule_id, fallback_idx).is_some();
    let is_builtin = SyntaxStudioState::is_builtin_endogenous_block(&rule.id);
    // `rule_scope_action_bar` renders the single authoritative read-only/built-in
    // banner at the top of the inspector; keep per-field inline reasons empty so
    // they never spam below every control.
    let dis_reason = String::new();
    let color_tooltip = if is_builtin {
        tr("syntax_studio.builtin_rule_hint")
    } else {
        scope_readonly_reason(studio.scope)
    };

    let mut stack = col().w_full().min_w(0.0).gap(10.0);
    stack = stack.child(rule_scope_action_bar(
        false,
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
    let fence_err = rule_conflicts
        .iter()
        .find(|c| {
            c.kind == ConflictKind::InterRuleConflict
                || (c.kind == ConflictKind::InvalidPattern && id_err.is_none())
        })
        .map(|c| c.reason.clone());

    let enabled = rule.enabled;
    let top_bar = rule.top_bar.unwrap_or(false);
    let collapsible = rule.collapsible.unwrap_or(false);
    let default_collapsed = rule.default_collapsed.unwrap_or(false);
    let kind_idx = match rule.kind {
        CustomBlockKind::Fenced => 0,
        CustomBlockKind::Directive => 1,
    };
    let kind_labels = [
        tr("syntax_studio.block_kind_fenced"),
        tr("syntax_studio.block_kind_single_line"),
    ];
    let export_idx = BLOCK_EXPORTS
        .iter()
        .position(|&s| s == rule.export)
        .unwrap_or(0);
    let export_options = vec![
        RadioOption {
            label: tr("syntax_studio.export_block_quote"),
            description: None,
            disabled: false,
        },
        RadioOption {
            label: tr("syntax_studio.export_block_titled"),
            description: None,
            disabled: false,
        },
        RadioOption {
            label: tr("syntax_studio.export_block_plain"),
            description: None,
            disabled: false,
        },
        RadioOption {
            label: tr("syntax_studio.export_block_html_details"),
            description: None,
            disabled: false,
        },
    ];

    let default_collapsed_disabled = !editable || !collapsible;
    let default_collapsed_reason = if !editable {
        String::new()
    } else {
        tr("syntax_studio.requires_collapsible")
    };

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
                    if l(host).mutate_selected_block(|r| r.enabled = !enabled) {
                        d(host, StudioHostAction::PreviewChanged, None);
                    }
                }
            },
        ))
        .child(custom_text_row(
            "studio-custom-id",
            tr("syntax_studio.field_id"),
            &studio.form.rule_id,
            "card-block",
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
            "Info Card",
            !editable,
            &dis_reason,
            None,
            theme,
            lens,
            dispatch,
            |f| &mut f.rule_name,
        ))
        .child(segmented_item(
            SettingItemMeta::new("studio-block-kind", tr("syntax_studio.field_block_kind"))
                .stacked()
                .disabled(!editable)
                .disabled_reason(dis_reason.clone()),
            &kind_labels,
            Some(kind_idx),
            None,
            theme,
            {
                let l = Rc::clone(lens);
                let d = Rc::clone(dispatch);
                move |host: &mut S, idx, tx| {
                    let kind = if idx == 1 {
                        CustomBlockKind::Directive
                    } else {
                        CustomBlockKind::Fenced
                    };
                    if l(host).set_custom_block_kind(kind) {
                        d(host, StudioHostAction::PreviewChanged, Some(tx));
                    }
                }
            },
        ))
        .child(custom_text_row(
            "studio-block-fence",
            tr("syntax_studio.field_fence_type"),
            &studio.form.block_fence_type,
            "card",
            !editable,
            &dis_reason,
            fence_err,
            theme,
            lens,
            dispatch,
            |f| &mut f.block_fence_type,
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
        .child(color_editor_item(
            "studio-custom-border",
            tr("syntax_studio.field_border_color"),
            rule.border_color.as_deref(),
            StyleColorSlot::Foreground,
            true,
            !editable,
            &color_tooltip,
            studio,
            theme,
            lens,
            dispatch,
        ))
        .child(color_editor_item(
            "studio-custom-accent",
            tr("settings.style_accent_color"),
            rule.accent_bar_color.as_deref(),
            StyleColorSlot::Accent,
            false,
            !editable,
            &color_tooltip,
            studio,
            theme,
            lens,
            dispatch,
        ))
        .child(custom_block_num_row(
            "studio-custom-block-radius",
            tr("settings.style_radius"),
            &studio.form.radius,
            Some(f64::from(rule.border_radius.unwrap_or(8.0))),
            SPEC_CUSTOM_BLOCK_RADIUS,
            !editable,
            &dis_reason,
            theme,
            lens,
            dispatch,
            |f| &mut f.radius,
            |r, v| r.border_radius = v.map(|x| x as f32),
        ))
        .child(custom_block_num_row(
            "studio-custom-block-margin",
            tr("syntax_studio.field_margin_y"),
            &studio.form.margin_top,
            Some(f64::from(rule.margin_y.unwrap_or(10.0))),
            SPEC_CUSTOM_BLOCK_MARGIN_Y,
            !editable,
            &dis_reason,
            theme,
            lens,
            dispatch,
            |f| &mut f.margin_top,
            |r, v| r.margin_y = v.map(|x| x as f32),
        ))
        .child(custom_block_num_row(
            "studio-custom-block-px",
            tr("settings.style_padding_x"),
            &studio.form.padding_x,
            Some(f64::from(rule.padding_x.unwrap_or(16.0))),
            SPEC_CUSTOM_BLOCK_PADDING_X,
            !editable,
            &dis_reason,
            theme,
            lens,
            dispatch,
            |f| &mut f.padding_x,
            |r, v| r.padding_x = v.map(|x| x as f32),
        ))
        .child(custom_block_num_row(
            "studio-custom-block-py",
            tr("settings.style_padding_y"),
            &studio.form.padding_y,
            Some(f64::from(rule.padding_y.unwrap_or(12.0))),
            SPEC_CUSTOM_BLOCK_PADDING_Y,
            !editable,
            &dis_reason,
            theme,
            lens,
            dispatch,
            |f| &mut f.padding_y,
            |r, v| r.padding_y = v.map(|x| x as f32),
        ))
        .child(custom_block_num_row(
            "studio-custom-block-max-w",
            tr("syntax_studio.field_max_width"),
            &studio.form.block_max_width,
            rule.max_width.map(f64::from),
            SPEC_CUSTOM_BLOCK_MAX_WIDTH,
            !editable,
            &dis_reason,
            theme,
            lens,
            dispatch,
            |f| &mut f.block_max_width,
            |r, v| r.max_width = v.map(|x| x as f32),
        ))
        .child(custom_block_num_row(
            "studio-custom-block-cols",
            tr("syntax_studio.field_columns"),
            &studio.form.block_columns,
            Some(f64::from(rule.columns.unwrap_or(1))),
            SPEC_CUSTOM_BLOCK_COLUMNS,
            !editable,
            &dis_reason,
            theme,
            lens,
            dispatch,
            |f| &mut f.block_columns,
            |r, v| r.columns = v.map(|x| x.round().clamp(1.0, 4.0) as u8),
        ))
        .child(boolean_item(
            SettingItemMeta::new("studio-custom-top-bar", tr("syntax_studio.field_top_bar"))
                .disabled(!editable)
                .disabled_reason(dis_reason.clone()),
            top_bar,
            theme,
            {
                let l = Rc::clone(lens);
                let d = Rc::clone(dispatch);
                move |host: &mut S| {
                    if l(host).mutate_selected_block(|r| r.top_bar = Some(!top_bar)) {
                        d(host, StudioHostAction::PreviewChanged, None);
                    }
                }
            },
        ))
        .child(boolean_item(
            SettingItemMeta::new(
                "studio-custom-collapsible",
                tr("syntax_studio.field_collapsible"),
            )
            .disabled(!editable)
            .disabled_reason(dis_reason.clone()),
            collapsible,
            theme,
            {
                let l = Rc::clone(lens);
                let d = Rc::clone(dispatch);
                move |host: &mut S| {
                    if l(host).mutate_selected_block(|r| {
                        r.collapsible = Some(!collapsible);
                        if collapsible {
                            r.default_collapsed = Some(false);
                        }
                    }) {
                        d(host, StudioHostAction::PreviewChanged, None);
                    }
                }
            },
        ))
        .child(boolean_item(
            SettingItemMeta::new(
                "studio-custom-default-collapsed",
                tr("syntax_studio.field_default_collapsed"),
            )
            .disabled(default_collapsed_disabled)
            .disabled_reason(default_collapsed_reason),
            default_collapsed,
            theme,
            {
                let l = Rc::clone(lens);
                let d = Rc::clone(dispatch);
                move |host: &mut S| {
                    if l(host).mutate_selected_block(|r| {
                        r.default_collapsed = Some(!default_collapsed);
                    }) {
                        d(host, StudioHostAction::PreviewChanged, None);
                    }
                }
            },
        ))
        .child(radio_list_item(
            SettingItemMeta::new(
                "studio-custom-block-export",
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
                    if let Some(&strategy) = BLOCK_EXPORTS.get(idx)
                        && l(host).set_custom_block_export(strategy)
                    {
                        d(host, StudioHostAction::PreviewChanged, None);
                    }
                }
            },
        ))
}

#[allow(clippy::too_many_arguments)]
fn custom_block_num_row<S: 'static>(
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
    apply_fn: impl Fn(&mut pica_markdown::CustomBlockRule, Option<f64>) + Clone + 'static,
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
                && l_chg(host).mutate_selected_block(|r| a_chg(r, Some(v)))
            {
                d_chg(host, StudioHostAction::PreviewChanged, Some(tx));
            }
        },
        move |host: &mut S, val, tx| {
            if l_com(host).mutate_selected_block(|r| apply_fn(r, val)) {
                d_com(host, StudioHostAction::PreviewChanged, Some(tx));
            }
        },
    )
}
