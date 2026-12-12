use std::rc::Rc;

use rune::{El, ScrollSpec, TextEdit, TextStyle, Tx, col, row, text, text_input};

use crate::i18n::{tr, tr_fmt};
use crate::setting_item::{self, SettingItemMeta, TextItemOptions};
use crate::settings::{PanelLens, PromptEditorForm, SettingsPanel, UpdateCheckState};
use crate::theme::{WorkbenchTheme, focus_color};

use super::{section_block, small_button};

/// Builds the About section (version, platform, CLI control-plane info, and manual update check).
pub(crate) fn about_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let check_lens = Rc::clone(&lens);
    let mut actions = row().gap(8.0).items_center().child(small_button(
        "settings-about-check-updates",
        tr("settings.about_check_updates"),
        theme,
        move |host, _tx| {
            check_lens(host).start_update_check();
        },
    ));
    let (status_text, status_color) = match panel.update_check() {
        UpdateCheckState::Idle => (
            tr_fmt!(
                "settings.about_host_version",
                version => env!("CARGO_PKG_VERSION");
                "Pica"
            ),
            theme.muted,
        ),
        UpdateCheckState::Checking => (tr("settings.about_update_checking"), theme.info),
        UpdateCheckState::Done(Ok(check)) => {
            if check.is_update_available() {
                let url = check.release_url.clone();
                actions = actions.child(small_button(
                    "settings-about-open-release",
                    tr("settings.about_open_release"),
                    theme,
                    move |_host: &mut S, tx| {
                        let _ = tx.open_url(&url);
                    },
                ));
                (
                    tr_fmt!(
                        "settings.about_update_available_pair",
                        latest => check.latest,
                        current => check.current;
                        "Update available"
                    ),
                    theme.accent,
                )
            } else {
                (
                    tr_fmt!(
                        "settings.about_up_to_date_version",
                        version => check.current;
                        "Up to date"
                    ),
                    theme.saved,
                )
            }
        }
        UpdateCheckState::Done(Err(err)) => (err.clone(), theme.error),
    };

    section_block(tr("settings.section_about"), tr("settings.about"), theme)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    text(status_text)
                        .key("settings-about-status")
                        .font(theme.detail)
                        .color(status_color)
                        .wrap_anywhere()
                        .grow(1.0),
                )
                .child(actions),
        )
        .child(
            text(format!(
                "{}: {} / {}",
                tr("settings.about_platform"),
                std::env::consts::OS,
                std::env::consts::ARCH
            ))
            .font(theme.detail)
            .color(theme.muted),
        )
        .child(
            text(tr("settings.cli_control_plane_note"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
}

/// Builds the AI Publish Templates & Prompts section (`SettingsSection::AiPrompts`).
///
/// Preserves immediate persistence (`apply_selected_prompt_edits` -> `settings.toml`)
/// while reusing the unified Setting Item text/custom controls.
pub(crate) fn ai_prompts_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let templates = &panel.draft().ai_prompts.templates;
    let form = panel.prompt_form();
    let selected_id = form.selected_id.as_deref();

    let new_l = Rc::clone(&lens);
    let dup_l = Rc::clone(&lens);
    let del_l = Rc::clone(&lens);
    let reset_l = Rc::clone(&lens);

    let mut toolbar = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(small_button(
            "settings-ai-prompts-new",
            tr("settings.ai_prompts_new"),
            theme,
            move |host, _tx| {
                new_l(host).create_prompt_template();
            },
        ));
    if selected_id.is_some() {
        toolbar = toolbar
            .child(small_button(
                "settings-ai-prompts-duplicate",
                tr("settings.ai_prompts_duplicate"),
                theme,
                move |host, _tx| {
                    dup_l(host).duplicate_selected_prompt_template();
                },
            ))
            .child(small_button(
                "settings-ai-prompts-delete",
                tr("settings.ai_prompts_delete"),
                theme,
                move |host, _tx| {
                    del_l(host).delete_selected_prompt_template();
                },
            ));
    }
    toolbar = toolbar.child(small_button(
        "settings-ai-prompts-reset",
        tr("settings.ai_prompts_reset_defaults"),
        theme,
        move |host, _tx| {
            reset_l(host).reset_default_prompt_templates();
        },
    ));

    let mut root = section_block(
        tr("settings.section_ai_prompts"),
        tr("settings.section_ai_prompts_description"),
        theme,
    )
    .child(toolbar);

    if templates.is_empty() {
        return root.child(
            text(tr("settings.ai_prompts_empty"))
                .key("settings-ai-prompts-empty")
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }

    let mut chips = row()
        .key("settings-ai-prompts-list")
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(6.0);
    for tpl in templates {
        let is_selected = selected_id.is_some_and(|id| id.eq_ignore_ascii_case(&tpl.id));
        let select_l = Rc::clone(&lens);
        let target_id = tpl.id.clone();
        let chip_label = format!("{} ({})", tpl.name, tpl.id);
        chips = chips.child(
            row()
                .key(format!("settings-ai-prompt-chip-{}", tpl.id))
                .role("button")
                .label(chip_label.clone())
                .checked(is_selected)
                .focusable(true)
                .min_h(28.0)
                .px(10.0)
                .center()
                .radius(6.0)
                .fill(if is_selected {
                    theme.active_tab
                } else {
                    theme.sunken
                })
                .border(
                    1.0,
                    if is_selected {
                        theme.accent
                    } else {
                        theme.rule
                    },
                )
                .hover(theme.hover)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_press(move |host: &mut S, _tx: &mut Tx| {
                    select_l(host).select_prompt_template(&target_id);
                })
                .child(
                    text(chip_label)
                        .font(theme.detail)
                        .color(if is_selected { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
        );
    }
    root = root.child(chips);

    if selected_id.is_some() {
        let prompt_field =
            |key: &'static str,
             label_key: &'static str,
             placeholder_key: Option<&'static str>,
             value: &TextEdit,
             proj: fn(&mut PromptEditorForm) -> &mut TextEdit| {
                let edit_l = Rc::clone(&lens);
                let chg_l = Rc::clone(&lens);
                col().grow(1.0).min_w(220.0).child(setting_item::text_item(
                    SettingItemMeta::new(key, tr(label_key)).stacked(),
                    value,
                    TextItemOptions {
                        placeholder: placeholder_key.map_or_else(String::new, tr),
                        ..TextItemOptions::default()
                    },
                    theme,
                    move |host| proj(edit_l(host).prompt_form_mut()),
                    move |host, _tx| {
                        chg_l(host).apply_selected_prompt_edits();
                    },
                ))
            };

        let body_edit_l = Rc::clone(&lens);
        let body_chg_l = Rc::clone(&lens);
        let body_input = text_input(&form.body, TextStyle::new(12.5, 420.0).lh(18.0))
            .key("settings-ai-prompt-body")
            .role("textbox")
            .label(tr("settings.ai_prompts_field_prompt"))
            .placeholder(
                tr("settings.ai_prompts_field_prompt_placeholder"),
                theme.muted,
            )
            .color(theme.ink)
            .caret(theme.accent, theme.selection)
            .w_full()
            .h(140.0)
            .px(10.0)
            .py(8.0)
            .fill(theme.paper)
            .outline(1.0, 0.0, theme.rule)
            .radius(6.0)
            .scroll(ScrollSpec::default())
            .focus_ring(1.5, 1.0, focus_color(theme))
            .on_edit(move |host| &mut body_edit_l(host).prompt_form_mut().body)
            .on_input_change(move |host, _tx| {
                body_chg_l(host).apply_selected_prompt_edits();
            });
        let body_item = setting_item::custom_item(
            SettingItemMeta::new(
                "settings-ai-prompt-body-wrap",
                tr("settings.ai_prompts_field_prompt"),
            )
            .stacked(),
            body_input,
            theme,
        );

        let mut editor = col()
            .key("settings-ai-prompt-editor")
            .w_full()
            .min_w(0.0)
            .gap(10.0)
            .pt(8.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.6))
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .flex_wrap()
                    .gap(10.0)
                    .child(prompt_field(
                        "settings-ai-prompt-id",
                        "settings.ai_prompts_field_id",
                        None,
                        &form.id,
                        |f| &mut f.id,
                    ))
                    .child(prompt_field(
                        "settings-ai-prompt-name",
                        "settings.ai_prompts_field_name",
                        None,
                        &form.name,
                        |f| &mut f.name,
                    )),
            )
            .child(prompt_field(
                "settings-ai-prompt-desc",
                "settings.ai_prompts_field_description",
                None,
                &form.description,
                |f| &mut f.description,
            ))
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .flex_wrap()
                    .gap(10.0)
                    .child(prompt_field(
                        "settings-ai-prompt-output-dir",
                        "settings.ai_prompts_field_output_dir",
                        None,
                        &form.output_dir,
                        |f| &mut f.output_dir,
                    ))
                    .child(prompt_field(
                        "settings-ai-prompt-filename",
                        "settings.ai_prompts_field_filename",
                        None,
                        &form.filename,
                        |f| &mut f.filename,
                    )),
            )
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .flex_wrap()
                    .gap(10.0)
                    .child(prompt_field(
                        "settings-ai-prompt-frontmatter",
                        "settings.ai_prompts_field_frontmatter",
                        Some("settings.ai_prompts_field_frontmatter_hint"),
                        &form.frontmatter,
                        |f| &mut f.frontmatter,
                    ))
                    .child(prompt_field(
                        "settings-ai-prompt-headings",
                        "settings.ai_prompts_field_headings",
                        Some("settings.ai_prompts_field_headings_hint"),
                        &form.headings,
                        |f| &mut f.headings,
                    )),
            )
            .child(body_item);

        if let Some(err) = form.error.as_deref() {
            editor = editor.child(
                text(err.to_owned())
                    .key("settings-ai-prompt-error")
                    .role("alert")
                    .font(theme.detail)
                    .color(theme.error)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            );
        }

        editor = editor.child(
            text(tr("settings.ai_prompts_cli_hint"))
                .font(theme.detail)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
        root = root.child(editor);
    }

    root
}

/// Custom Syntax Rules launch card: summarizes configured global rules and
/// opens the independent Syntax Studio for full visual + TOML editing across
/// Global (`settings.toml`) and Workspace (`.pica-syntax.toml`) scopes.
pub(crate) fn custom_syntax_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let custom = &panel.draft().custom_syntax;
    let inline_count = custom.inline.len();
    let block_count = custom.block.len();
    let report = pica_markdown::check_syntax_rules(custom);

    let l_global = Rc::clone(&lens);
    let l_ws = Rc::clone(&lens);

    let mut root = col()
        .key("settings-custom-syntax-section")
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(tr("settings.section_custom_syntax"))
                        .font(theme.label_sm)
                        .color(theme.ink)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                )
                .child(
                    text(tr("settings.section_custom_syntax_description"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .gap(8.0)
                .child(crate::ui_kit::stat_pill(
                    tr("syntax_studio.custom_inline_group"),
                    inline_count.to_string(),
                    theme,
                ))
                .child(crate::ui_kit::stat_pill(
                    tr("syntax_studio.custom_block_group"),
                    block_count.to_string(),
                    theme,
                )),
        );

    if !report.is_safe() {
        let count = report.errors().count().to_string();
        root = root.child(
            crate::ui_kit::notice_banner(
                "settings-custom-syntax-conflict-note",
                tr_fmt!(
                    "syntax_studio.checker_blocking_summary",
                    count => count;
                    "Syntax rules have blocking conflicts."
                ),
                crate::ui_kit::Tone::Danger,
                theme,
            )
            .role("alert"),
        );
    }

    root.child(
        row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .gap(8.0)
            .child(crate::ui_kit::action_chip(
                "settings-open-syntax-studio",
                tr("syntax_studio.open_studio"),
                crate::ui_kit::Tone::Primary,
                false,
                false,
                theme,
                move |host: &mut S| {
                    l_global(host).request_open_syntax_studio(
                        crate::syntax_studio::StudioLaunchTarget::CustomRules(
                            crate::syntax_studio::StudioScope::Global,
                        ),
                    );
                },
            ))
            .child(crate::ui_kit::action_chip(
                "settings-open-syntax-studio-workspace",
                tr("syntax_studio.open_workspace_scope"),
                crate::ui_kit::Tone::Subtle,
                false,
                false,
                theme,
                move |host: &mut S| {
                    l_ws(host).request_open_syntax_studio(
                        crate::syntax_studio::StudioLaunchTarget::CustomRules(
                            crate::syntax_studio::StudioScope::Workspace,
                        ),
                    );
                },
            )),
    )
}
