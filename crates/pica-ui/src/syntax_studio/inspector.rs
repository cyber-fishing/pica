//! Right-column 2 — Current Item Inspector assembled strictly from the 4
//! reusable building blocks in [`super::form_style_blocks`] and
//! [`super::form_custom_blocks`].

use std::rc::Rc;

use rune::{El, ScrollSpec, col, row, text};
use rune_kit::ScrollBar as _;

use super::STUDIO_CHECKER_KEY;
use super::draft::SyntaxStudioState;
use super::form_custom_blocks::{
    interaction_block_custom_block, trigger_block_custom_block, trigger_block_custom_inline,
};
use super::form_style_blocks::{
    container_block_builtin, container_block_custom_block, container_block_custom_inline,
    typography_block_builtin, typography_block_custom_inline,
};
use super::model::{StudioScope, StudioSelection};
use super::view::{StudioDispatch, StudioHostAction, StudioLens};
use crate::i18n::{tr, tr_fmt};
use crate::style_customizer::SyntaxStyleTarget;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip_tx, notice_banner};

/// Renders the right-most Current Item Inspector column using reusable form blocks.
pub(crate) fn inspector_column<S: 'static>(
    studio: &SyntaxStudioState,
    theme: WorkbenchTheme,
    has_workspace: bool,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let report = studio.merged_check_report();
    let mut scroll_inner = col().w_full().min_w(0.0).px(12.0).py(12.0).gap(12.0);

    if !report.is_safe() {
        let count = report.errors().count().to_string();
        scroll_inner = scroll_inner.child(
            notice_banner(
                STUDIO_CHECKER_KEY,
                tr_fmt!(
                    "syntax_studio.checker_blocking_summary",
                    count => count;
                    "Syntax rules have blocking conflicts."
                ),
                Tone::Danger,
                theme,
            )
            .role("alert"),
        );
    }

    let content = match &studio.selection {
        StudioSelection::Builtin(target) => {
            assemble_builtin(studio, *target, theme, has_workspace, lens, dispatch)
        }
        StudioSelection::CustomInline { id, fallback_idx } => assemble_custom_inline(
            studio,
            id,
            *fallback_idx,
            &report,
            theme,
            has_workspace,
            lens,
            dispatch,
        ),
        StudioSelection::CustomBlock { id, fallback_idx } => assemble_custom_block(
            studio,
            id,
            *fallback_idx,
            &report,
            theme,
            has_workspace,
            lens,
            dispatch,
        ),
    };
    scroll_inner = scroll_inner.child(content);

    col()
        .key("syntax-studio-inspector-visual")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(
            row().px(12.).py(12.).w_full().min_w(0.).child(
                text(super::preview::active_selection_label(studio))
                    .font(theme.label_sm)
                    .color(theme.ink)
                    .truncate()
                    .min_w(0.),
            ),
        )
        .child(
            col()
                .key("syntax-studio-inspector-scroll")
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(scroll_inner)
                .scroll_bar(&theme.kit()),
        )
}

fn assemble_builtin<S: 'static>(
    studio: &SyntaxStudioState,
    target: SyntaxStyleTarget,
    theme: WorkbenchTheme,
    has_workspace: bool,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let disabled = studio.scope != StudioScope::Global;
    let dis_reason = tr("syntax_studio.builtin_global_only_reason");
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

    let (l_rst, d_rst) = (Rc::clone(lens), Rc::clone(dispatch));
    let (l_all, d_all) = (Rc::clone(lens), Rc::clone(dispatch));

    stack
        .child(typography_block_builtin(
            studio,
            target,
            disabled,
            &dis_reason,
            theme,
            lens,
            dispatch,
        ))
        .child(container_block_builtin(
            studio,
            target,
            disabled,
            &dis_reason,
            theme,
            lens,
            dispatch,
        ))
        .child(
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
                        if l_all(host).reset_all_builtin_styles() {
                            d_all(host, StudioHostAction::PreviewChanged, Some(tx));
                        }
                    },
                )),
        )
}

#[allow(clippy::too_many_arguments)]
fn assemble_custom_inline<S: 'static>(
    studio: &SyntaxStudioState,
    rule_id: &str,
    fallback_idx: usize,
    report: &pica_markdown::SyntaxCheckReport,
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
    let color_tooltip = scope_readonly_reason(studio.scope);
    let mut stack = col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(rule_scope_action_bar(
            true,
            &rule.id,
            editable,
            studio.scope,
            has_workspace,
            theme,
            lens,
            dispatch,
        ));
    if let Some(first) = report
        .conflicts
        .iter()
        .find(|c| c.rule_id.eq_ignore_ascii_case(&rule.id))
    {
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
    stack
        .child(trigger_block_custom_inline(
            studio, rule, report, editable, theme, lens, dispatch,
        ))
        .child(typography_block_custom_inline(
            studio,
            rule,
            editable,
            &color_tooltip,
            theme,
            lens,
            dispatch,
        ))
        .child(container_block_custom_inline(
            studio,
            rule,
            editable,
            &color_tooltip,
            theme,
            lens,
            dispatch,
        ))
}

#[allow(clippy::too_many_arguments)]
fn assemble_custom_block<S: 'static>(
    studio: &SyntaxStudioState,
    rule_id: &str,
    fallback_idx: usize,
    report: &pica_markdown::SyntaxCheckReport,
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
    let color_tooltip = if is_builtin {
        tr("syntax_studio.builtin_rule_hint")
    } else {
        scope_readonly_reason(studio.scope)
    };
    let mut stack = col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(rule_scope_action_bar(
            false,
            &rule.id,
            editable,
            studio.scope,
            has_workspace,
            theme,
            lens,
            dispatch,
        ));
    if let Some(first) = report
        .conflicts
        .iter()
        .find(|c| c.rule_id.eq_ignore_ascii_case(&rule.id))
    {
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
    stack
        .child(trigger_block_custom_block(
            studio, rule, report, editable, theme, lens, dispatch,
        ))
        .child(container_block_custom_block(
            studio,
            rule,
            editable,
            &color_tooltip,
            theme,
            lens,
            dispatch,
        ))
        .child(interaction_block_custom_block(
            studio, rule, editable, theme, lens, dispatch,
        ))
}

fn scope_readonly_reason(scope: StudioScope) -> String {
    match scope {
        StudioScope::Workspace => tr("syntax_studio.global_rule_readonly_in_workspace"),
        StudioScope::Global => tr("syntax_studio.workspace_rule_readonly_in_global"),
    }
}

#[allow(clippy::too_many_arguments)]
fn rule_scope_action_bar<S: 'static>(
    is_inline: bool,
    rule_id: &str,
    editable: bool,
    scope: StudioScope,
    has_workspace: bool,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let is_builtin = !is_inline && SyntaxStudioState::is_builtin_endogenous_block(rule_id);
    if editable {
        let (l_dup, d_dup) = (Rc::clone(lens), Rc::clone(dispatch));
        let (l_del, d_del) = (Rc::clone(lens), Rc::clone(dispatch));
        let del_id = rule_id.to_owned();
        return row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .gap(6.0)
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
    }

    if is_builtin {
        let (l_cust, d_cust) = (Rc::clone(lens), Rc::clone(dispatch));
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
        let (l_ov, d_ov) = (Rc::clone(lens), Rc::clone(dispatch));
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
