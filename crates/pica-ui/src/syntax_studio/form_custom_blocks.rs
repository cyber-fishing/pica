//! Interaction and Trigger building blocks for custom Syntax Studio rules (`#627`):
//! 3. `interaction_block_custom_block` — collapsible, default collapsed, columns, export.
//! 4. `trigger_block_*` — enabled, id, name, delimiters/regex/icon or block kind/fence keyword.

use std::rc::Rc;

use pica_markdown::{
    ConflictKind, CustomBlockKind, CustomBlockRule, CustomInlineRule, SyntaxCheckReport,
    SyntaxConflict,
};
use pica_settings::{BlockExportStrategySetting, InlineExportStrategySetting};
use rune::{El, col};

use super::draft::SyntaxStudioState;
use super::form_controls::{block_section, custom_block_num_row, custom_text_row};
use super::model::SPEC_CUSTOM_BLOCK_COLUMNS;
use super::view::{StudioDispatch, StudioHostAction, StudioLens};
use crate::i18n::tr;
use crate::setting_item::{
    RadioOption, SettingItemMeta, boolean_item, radio_list_item, segmented_item,
};
use crate::theme::WorkbenchTheme;

const INLINE_EXPORTS: [InlineExportStrategySetting; 5] = [
    InlineExportStrategySetting::PlainText,
    InlineExportStrategySetting::Bold,
    InlineExportStrategySetting::Italic,
    InlineExportStrategySetting::Code,
    InlineExportStrategySetting::Brackets,
];

const BLOCK_EXPORTS: [BlockExportStrategySetting; 4] = [
    BlockExportStrategySetting::Blockquote,
    BlockExportStrategySetting::TitledSection,
    BlockExportStrategySetting::PlainBody,
    BlockExportStrategySetting::HtmlDetails,
];

fn find_rule_id_error(conflicts: &[&SyntaxConflict]) -> Option<String> {
    conflicts
        .iter()
        .find(|c| {
            c.kind == ConflictKind::InvalidPattern
                && (c.reason.to_ascii_lowercase().contains("id")
                    || c.reason.contains("标识符")
                    || c.reason.contains("重复"))
        })
        .map(|c| c.reason.clone())
}

/// Block 3: Interaction & layout controls (collapsible, default collapsed, columns, export).
pub(super) fn interaction_block_custom_block<S: 'static>(
    studio: &SyntaxStudioState,
    rule: &CustomBlockRule,
    editable: bool,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let collapsible = rule.collapsible.unwrap_or(false);
    let default_collapsed = rule.default_collapsed.unwrap_or(false);
    let default_collapsed_disabled = !editable || !collapsible;
    let default_collapsed_reason = if !editable {
        String::new()
    } else {
        tr("syntax_studio.requires_collapsible")
    };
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
    let (l_col, d_col) = (Rc::clone(lens), Rc::clone(dispatch));
    let (l_def, d_def) = (Rc::clone(lens), Rc::clone(dispatch));
    let (l_exp, d_exp) = (Rc::clone(lens), Rc::clone(dispatch));

    let stack = col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(boolean_item(
            SettingItemMeta::new(
                "studio-custom-collapsible",
                tr("syntax_studio.field_collapsible"),
            )
            .disabled(!editable),
            collapsible,
            theme,
            move |host: &mut S| {
                if l_col(host).mutate_selected_block(|r| {
                    r.collapsible = Some(!collapsible);
                    if collapsible {
                        r.default_collapsed = Some(false);
                    }
                }) {
                    d_col(host, StudioHostAction::PreviewChanged, None);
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
            move |host: &mut S| {
                if l_def(host).mutate_selected_block(|r| {
                    r.default_collapsed = Some(!default_collapsed);
                }) {
                    d_def(host, StudioHostAction::PreviewChanged, None);
                }
            },
        ))
        .child(custom_block_num_row(
            "studio-custom-block-cols",
            tr("syntax_studio.field_columns"),
            &studio.form.block_columns,
            Some(f64::from(rule.columns.unwrap_or(1))),
            SPEC_CUSTOM_BLOCK_COLUMNS,
            !editable,
            theme,
            lens,
            dispatch,
            |f| &mut f.block_columns,
            |r, v| r.columns = v.map(|x| x.round().clamp(1.0, 4.0) as u8),
        ))
        .child(radio_list_item(
            SettingItemMeta::new(
                "studio-custom-block-export",
                tr("syntax_studio.field_export_strategy"),
            )
            .stacked()
            .disabled(!editable),
            &export_options,
            Some(export_idx),
            theme,
            move |host: &mut S, idx| {
                if let Some(&strategy) = BLOCK_EXPORTS.get(idx)
                    && l_exp(host).set_custom_block_export(strategy)
                {
                    d_exp(host, StudioHostAction::PreviewChanged, None);
                }
            },
        ));
    block_section(
        "studio-block-interaction",
        tr("syntax_studio.group_interaction"),
        stack,
        theme,
    )
}

/// Block 4: Trigger & syntax controls (custom inline rules).
#[allow(clippy::too_many_arguments)]
pub(super) fn trigger_block_custom_inline<S: 'static>(
    studio: &SyntaxStudioState,
    rule: &CustomInlineRule,
    report: &SyntaxCheckReport,
    editable: bool,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let rule_conflicts: Vec<_> = report
        .conflicts
        .iter()
        .filter(|c| c.rule_id.eq_ignore_ascii_case(&rule.id))
        .collect();
    let id_err = find_rule_id_error(&rule_conflicts);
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
    let (l_en, d_en) = (Rc::clone(lens), Rc::clone(dispatch));
    let (l_exp, d_exp) = (Rc::clone(lens), Rc::clone(dispatch));

    let stack = col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(boolean_item(
            SettingItemMeta::new("studio-custom-enabled", tr("syntax_studio.field_enabled"))
                .disabled(!editable),
            enabled,
            theme,
            move |host: &mut S| {
                if l_en(host).mutate_selected_inline(|r| r.enabled = !enabled) {
                    d_en(host, StudioHostAction::PreviewChanged, None);
                }
            },
        ))
        .child(custom_text_row(
            "studio-custom-id",
            tr("syntax_studio.field_id"),
            &studio.form.rule_id,
            "focus-tag",
            !editable,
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
            None,
            theme,
            lens,
            dispatch,
            |f| &mut f.inline_icon,
        ))
        .child(radio_list_item(
            SettingItemMeta::new(
                "studio-custom-inline-export",
                tr("syntax_studio.field_export_strategy"),
            )
            .stacked()
            .disabled(!editable),
            &export_options,
            Some(export_idx),
            theme,
            move |host: &mut S, idx| {
                if let Some(&strategy) = INLINE_EXPORTS.get(idx)
                    && l_exp(host).set_custom_inline_export(strategy)
                {
                    d_exp(host, StudioHostAction::PreviewChanged, None);
                }
            },
        ));
    block_section(
        "studio-block-trigger",
        tr("syntax_studio.group_trigger"),
        stack,
        theme,
    )
}

/// Block 4: Trigger & syntax controls (custom block rules).
#[allow(clippy::too_many_arguments)]
pub(super) fn trigger_block_custom_block<S: 'static>(
    studio: &SyntaxStudioState,
    rule: &CustomBlockRule,
    report: &SyntaxCheckReport,
    editable: bool,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let rule_conflicts: Vec<_> = report
        .conflicts
        .iter()
        .filter(|c| c.rule_id.eq_ignore_ascii_case(&rule.id))
        .collect();
    let id_err = find_rule_id_error(&rule_conflicts);
    let fence_err = rule_conflicts
        .iter()
        .find(|c| {
            c.kind == ConflictKind::InterRuleConflict
                || (c.kind == ConflictKind::InvalidPattern && id_err.is_none())
        })
        .map(|c| c.reason.clone());
    let enabled = rule.enabled;
    let kind_idx = match rule.kind {
        CustomBlockKind::Fenced => 0,
        CustomBlockKind::Directive => 1,
    };
    let kind_labels = [
        tr("syntax_studio.block_kind_fenced"),
        tr("syntax_studio.block_kind_single_line"),
    ];
    let (l_en, d_en) = (Rc::clone(lens), Rc::clone(dispatch));
    let (l_k, d_k) = (Rc::clone(lens), Rc::clone(dispatch));

    let stack = col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(boolean_item(
            SettingItemMeta::new("studio-custom-enabled", tr("syntax_studio.field_enabled"))
                .disabled(!editable),
            enabled,
            theme,
            move |host: &mut S| {
                if l_en(host).mutate_selected_block(|r| r.enabled = !enabled) {
                    d_en(host, StudioHostAction::PreviewChanged, None);
                }
            },
        ))
        .child(custom_text_row(
            "studio-custom-id",
            tr("syntax_studio.field_id"),
            &studio.form.rule_id,
            "card-block",
            !editable,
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
            None,
            theme,
            lens,
            dispatch,
            |f| &mut f.rule_name,
        ))
        .child(segmented_item(
            SettingItemMeta::new("studio-block-kind", tr("syntax_studio.field_block_kind"))
                .stacked()
                .disabled(!editable),
            &kind_labels,
            Some(kind_idx),
            None,
            theme,
            move |host: &mut S, idx, tx| {
                let kind = if idx == 1 {
                    CustomBlockKind::Directive
                } else {
                    CustomBlockKind::Fenced
                };
                if l_k(host).set_custom_block_kind(kind) {
                    d_k(host, StudioHostAction::PreviewChanged, Some(tx));
                }
            },
        ))
        .child(custom_text_row(
            "studio-block-fence",
            tr("syntax_studio.field_fence_type"),
            &studio.form.block_fence_type,
            "card",
            !editable,
            fence_err,
            theme,
            lens,
            dispatch,
            |f| &mut f.block_fence_type,
        ));
    block_section(
        "studio-block-trigger",
        tr("syntax_studio.group_trigger"),
        stack,
        theme,
    )
}
