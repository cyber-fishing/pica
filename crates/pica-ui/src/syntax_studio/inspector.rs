//! Right-column 2 — Current Item Inspector: Visual Mode (reusing `#447`
//! `setting_item::*` & `#516` `ui_kit::*`) and File/TOML Mode (`rune::TextEdit`).

use std::rc::Rc;

use rune::{Color, Cursor, El, ScrollSpec, TextEdit, col, el, row, text, text_input};

use super::draft::SyntaxStudioState;
use super::inspector_builtin::builtin_inspector;
use super::inspector_custom::custom_inline_inspector;
use super::inspector_custom_block::custom_block_inspector;
use super::model::{StudioScope, StudioSelection, StudioViewMode};
use super::view::{StudioDispatch, StudioHostAction, StudioLens};
use super::{STUDIO_CHECKER_KEY, STUDIO_FILE_EDITOR_KEY, STUDIO_FILE_ERROR_KEY};
use crate::i18n::{tr, tr_fmt};
use crate::setting_item::{SettingItemMeta, custom_item};
use crate::style_customizer::{COLOR_CHIPS, StyleColorSlot};
use crate::theme::{WorkbenchTheme, focus_color, resolve_color_spec};
use crate::ui_kit::{Tone, action_chip_tx, notice_banner, status_badge};

/// Renders the right-most Current Item Inspector column (Visual or File mode).
pub(crate) fn inspector_column<S: 'static>(
    studio: &SyntaxStudioState,
    theme: WorkbenchTheme,
    has_workspace: bool,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    match studio.view_mode {
        StudioViewMode::File => file_editor_view(studio, theme, lens, dispatch),
        StudioViewMode::Visual => {
            visual_inspector_view(studio, theme, has_workspace, lens, dispatch)
        }
    }
}

fn file_editor_view<S: 'static>(
    studio: &SyntaxStudioState,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let (file_name, scope_note) = match studio.scope {
        StudioScope::Global => (
            "settings.toml",
            tr("syntax_studio.file_global_preserve_note"),
        ),
        StudioScope::Workspace => (
            pica_markdown::WORKSPACE_SYNTAX_FILE,
            tr("syntax_studio.file_workspace_note"),
        ),
    };

    let l_edit = Rc::clone(lens);
    let l_change = Rc::clone(lens);
    let d_change = Rc::clone(dispatch);
    let d_copy = Rc::clone(dispatch);

    let editor = text_input(&studio.file_edit, theme.mono_xs)
        .key(STUDIO_FILE_EDITOR_KEY)
        .role("textbox")
        .label(tr("syntax_studio.file_editor_label"))
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w_full()
        .grow(1.0)
        .min_h(260.0)
        .px(12.0)
        .py(10.0)
        .fill(theme.canvas)
        .border(
            1.0,
            if studio.file_error.is_some() {
                theme.error
            } else {
                theme.rule.alpha(0.85)
            },
        )
        .radius(7.0)
        .scroll(ScrollSpec::default())
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(move |host| &mut l_edit(host).file_edit)
        .on_input_change(move |host, tx| {
            if l_change(host).on_file_text_changed() {
                d_change(host, StudioHostAction::PreviewChanged, Some(tx));
            }
        });

    let mut body = col()
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .child(
            text(scope_note)
                .font(theme.detail)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );

    if let Some(err) = &studio.file_error {
        body = body.child(
            notice_banner(
                STUDIO_FILE_ERROR_KEY,
                err.display_line(),
                Tone::Danger,
                theme,
            )
            .role("alert"),
        );
    }

    body = body.child(editor);

    col()
        .key("syntax-studio-inspector-file")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(theme.paper)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(6.0)
                .px(12.0)
                .py(9.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.75))
                .child(
                    row()
                        .min_w(0.0)
                        .shrink_by(1.0)
                        .items_center()
                        .gap(6.0)
                        .child(
                            text(tr("syntax_studio.file_title"))
                                .font(theme.label_sm)
                                .color(theme.ink)
                                .truncate()
                                .min_w(0.0),
                        )
                        .child(status_badge(file_name, Tone::Subtle, theme)),
                )
                .child(action_chip_tx(
                    "syntax-studio-copy-toml",
                    tr("syntax_studio.copy_toml"),
                    Tone::Subtle,
                    false,
                    false,
                    theme,
                    move |host: &mut S, tx| {
                        d_copy(host, StudioHostAction::CopyActiveToml, Some(tx));
                    },
                )),
        )
        .child(body)
}

fn visual_inspector_view<S: 'static>(
    studio: &SyntaxStudioState,
    theme: WorkbenchTheme,
    has_workspace: bool,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let mut scroll_inner = col().w_full().min_w(0.0).px(12.0).py(12.0).gap(12.0);

    if let Some(err) = &studio.file_error {
        let l_fix = Rc::clone(lens);
        scroll_inner = scroll_inner.child(
            col()
                .key(STUDIO_FILE_ERROR_KEY)
                .role("alert")
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .child(notice_banner(
                    "syntax-studio-visual-file-err-banner",
                    tr_fmt!(
                        "syntax_studio.visual_file_error_banner",
                        err => err.display_line();
                        "File (TOML) has syntax errors."
                    ),
                    Tone::Danger,
                    theme,
                ))
                .child(action_chip_tx(
                    "syntax-studio-jump-fix-toml",
                    tr("syntax_studio.jump_to_file_mode"),
                    Tone::Accent,
                    false,
                    false,
                    theme,
                    move |host: &mut S, _tx| {
                        l_fix(host).set_view_mode(StudioViewMode::File);
                    },
                )),
        );
    }

    let report = studio.merged_check_report();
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
            builtin_inspector(studio, *target, theme, has_workspace, lens, dispatch)
        }
        StudioSelection::CustomInline { id, fallback_idx } => custom_inline_inspector(
            studio,
            id,
            *fallback_idx,
            &report,
            theme,
            has_workspace,
            lens,
            dispatch,
        ),
        StudioSelection::CustomBlock { id, fallback_idx } => custom_block_inspector(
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
        .fill(theme.paper)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(6.0)
                .px(12.0)
                .py(9.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.75))
                .child(
                    text(tr("syntax_studio.inspector_title"))
                        .font(theme.label_sm)
                        .color(theme.ink)
                        .truncate()
                        .min_w(0.0),
                )
                .child(status_badge(
                    match &studio.selection {
                        StudioSelection::Builtin(t) => t.label(),
                        StudioSelection::CustomInline { .. } => {
                            tr("syntax_studio.custom_inline_badge")
                        }
                        StudioSelection::CustomBlock { .. } => {
                            tr("syntax_studio.custom_block_badge")
                        }
                    },
                    Tone::Subtle,
                    theme,
                )),
        )
        .child(
            col()
                .key("syntax-studio-inspector-scroll")
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(scroll_inner),
        )
}

/// Shared color swatch chips + custom HEX input inside a uniform Setting Item shell.
#[allow(clippy::too_many_arguments)]
pub(super) fn color_editor_item<S: 'static>(
    key_prefix: &'static str,
    title: String,
    current: Option<&str>,
    slot: StyleColorSlot,
    is_border: bool,
    disabled: bool,
    disabled_reason: &str,
    studio: &SyntaxStudioState,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let mut swatches = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(4.0)
        .items_center();
    for (token, name_key) in COLOR_CHIPS {
        let selected = current == token;
        let swatch = token.and_then(|t| resolve_color_spec(t, theme));
        let label = tr(name_key);
        let l = Rc::clone(lens);
        let d = Rc::clone(dispatch);
        let tok = token.map(str::to_owned);
        let slug = token.unwrap_or("default");

        let mut chip = row()
            .key(format!("{key_prefix}-{slug}"))
            .role("radio")
            .help(label.clone())
            .label(label)
            .checked(selected)
            .disabled(disabled)
            .shrink_by(0.0)
            .size(20.0, 20.0)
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
                    theme.rule.alpha(0.65)
                },
            )
            .focus_ring(1.5, 1.0, focus_color(theme));
        if !disabled {
            chip = chip
                .focusable(true)
                .cursor(Cursor::Pointer)
                .hover(theme.hover)
                .on_press(move |host: &mut S, tx: &mut rune::Tx| {
                    if l(host).set_selected_color(slot, is_border, tok.clone()) {
                        d(host, StudioHostAction::PreviewChanged, Some(tx));
                    }
                });
        }
        chip = chip.child(match swatch {
            Some(c) => el().size(12.0, 12.0).radius(6.0).fill(c),
            None => text("∅").font(theme.micro).color(theme.muted).a11y_hidden(),
        });
        swatches = swatches.child(chip);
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
    let l_edit = Rc::clone(lens);
    let l_chg = Rc::clone(lens);
    let d_chg = Rc::clone(dispatch);
    let hex_key = format!(
        "settings-style-hex-{}",
        if is_border { "border" } else { slot.slug() }
    );

    let mut hex_input = text_input(edit_ref, theme.mono_xs)
        .key(hex_key)
        .role("textbox")
        .label(title.clone())
        .placeholder("#RRGGBB", theme.muted)
        .single_line()
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .grow(1.0)
        .min_w(0.0)
        .px(8.0)
        .py(4.0)
        .fill(theme.canvas)
        .border(1.0, theme.rule.alpha(0.8))
        .radius(5.0)
        .focus_ring(1.5, 1.0, focus_color(theme));
    if !disabled {
        hex_input = hex_input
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

    let hex_row = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .child(
            el().size(16.0, 16.0)
                .shrink_by(0.0)
                .radius(4.0)
                .fill(preview_swatch.unwrap_or(Color::TRANSPARENT))
                .border(1.0, theme.rule),
        )
        .child(hex_input);

    let control = col()
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .child(swatches)
        .child(hex_row);

    custom_item(
        SettingItemMeta::new(key_prefix, title)
            .stacked()
            .disabled(disabled)
            .disabled_reason(disabled_reason.to_owned())
            .error(studio.form.hex_error.clone()),
        control,
        theme,
    )
}
