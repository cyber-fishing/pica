//! Right-column 1 — Syntax Library: Style Presets, grouped Built-in Syntax
//! Styles, grouped Custom Syntax Rules with provenance badges, and `+` preset
//! creation bar.

use std::rc::Rc;

use pica_settings::StylePresetId;
use rune::{Color, Cursor, El, ScrollSpec, col, el, row, text};

use super::draft::SyntaxStudioState;
use super::model::{
    CustomBlockPreset, LibraryRuleEntry, RuleProvenance, StudioNarrowTab, StudioScope,
    StudioSelection,
};
use super::view::{StudioDispatch, StudioHostAction, StudioLens};
use super::{
    STUDIO_ADD_CARD_KEY, STUDIO_ADD_COLUMNS_KEY, STUDIO_ADD_FOLD_KEY, STUDIO_ADD_INLINE_KEY,
};
use crate::i18n::tr;
use crate::style_customizer::{SyntaxStyleTarget, preset_label};
use crate::theme::{WorkbenchTheme, focus_color};
use crate::ui_kit::{Tone, action_chip_tx, status_badge};

/// Renders the Syntax Library column (presets + built-in styles + custom rules + `+` bar).
pub(crate) fn library_column<S: 'static>(
    studio: &SyntaxStudioState,
    theme: WorkbenchTheme,
    is_narrow: bool,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let presets = style_presets_section(studio, theme, lens, dispatch);
    let builtin_section = builtin_styles_section(studio, theme, is_narrow, lens);
    let custom_section = custom_rules_section(studio, theme, is_narrow, lens, dispatch);
    let add_bar = add_preset_bar(theme, is_narrow, lens, dispatch);

    col()
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(theme.sunken)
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
                    text(tr("syntax_studio.library_title"))
                        .font(theme.label_sm)
                        .color(theme.ink)
                        .truncate()
                        .min_w(0.0),
                )
                .child(status_badge(
                    match studio.scope {
                        StudioScope::Global => tr("syntax_studio.scope_global"),
                        StudioScope::Workspace => tr("syntax_studio.scope_workspace"),
                    },
                    match studio.scope {
                        StudioScope::Global => Tone::Subtle,
                        StudioScope::Workspace => Tone::Accent,
                    },
                    theme,
                )),
        )
        .child(
            col()
                .key("syntax-studio-library-scroll")
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .px(10.0)
                .py(10.0)
                .gap(12.0)
                .child(presets)
                .child(builtin_section)
                .child(custom_section),
        )
        .child(add_bar)
}

fn style_presets_section<S: 'static>(
    studio: &SyntaxStudioState,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let disabled = studio.scope != StudioScope::Global;
    let mut chips = row().w_full().min_w(0.0).flex_wrap().gap(5.0);
    for preset in StylePresetId::ALL {
        let active = studio.draft_global.styles == preset.syntax_styles();
        let l = Rc::clone(lens);
        let d = Rc::clone(dispatch);
        chips = chips.child(action_chip_tx(
            format!("settings-style-preset-{}", preset.slug()),
            preset_label(preset),
            if active { Tone::Accent } else { Tone::Subtle },
            active,
            disabled,
            theme,
            move |host: &mut S, tx| {
                if l(host).apply_style_preset(preset) {
                    d(host, StudioHostAction::PreviewChanged, Some(tx));
                }
            },
        ));
    }

    let mut sec = col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(
            text(tr("settings.style_presets_title"))
                .font(theme.micro)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .child(chips);
    if disabled {
        sec = sec.child(
            text(tr("syntax_studio.builtin_global_only_short"))
                .font(theme.micro)
                .color(theme.muted.alpha(0.85))
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
    }
    sec
}

fn builtin_styles_section<S: 'static>(
    studio: &SyntaxStudioState,
    theme: WorkbenchTheme,
    is_narrow: bool,
    lens: &StudioLens<S>,
) -> El {
    let groups: [(&str, &[SyntaxStyleTarget]); 4] = [
        (
            "settings.style_studio_group_page",
            &SyntaxStyleTarget::PAGE_GROUP,
        ),
        (
            "settings.style_studio_group_headings",
            &SyntaxStyleTarget::HEADING_GROUP,
        ),
        (
            "settings.style_studio_group_blocks",
            &SyntaxStyleTarget::BLOCK_GROUP,
        ),
        (
            "settings.style_studio_group_inline",
            &SyntaxStyleTarget::INLINE_GROUP,
        ),
    ];

    let mut box_col = col().w_full().min_w(0.0).gap(8.0);
    for (title_key, targets) in groups {
        let mut list = col().w_full().min_w(0.0).gap(3.0);
        for &target in targets {
            list = list.child(builtin_target_row(studio, target, theme, is_narrow, lens));
        }
        box_col = box_col.child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(tr(title_key))
                        .font(theme.micro)
                        .color(theme.muted)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                )
                .child(list),
        );
    }
    box_col
}

fn builtin_target_row<S: 'static>(
    studio: &SyntaxStudioState,
    target: SyntaxStyleTarget,
    theme: WorkbenchTheme,
    is_narrow: bool,
    lens: &StudioLens<S>,
) -> El {
    let selected = studio.selection == StudioSelection::Builtin(target);
    let modified = target
        .inline_ref(&studio.draft_global.styles)
        .is_some_and(|i| !i.is_empty())
        || target
            .block_ref(&studio.draft_global.styles)
            .is_some_and(|b| !b.is_empty());
    let label = target.label();
    let token = builtin_token_summary(target);
    let l = Rc::clone(lens);

    let mut item = row()
        .key(format!("settings-style-target-{}", target.key_slug()))
        .role("option")
        .label(label.clone())
        .a11y_selected(selected)
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .items_center()
        .radius(6.0)
        .cursor(Cursor::Pointer)
        .fill(if selected {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if selected {
                theme.accent.alpha(0.55)
            } else {
                Color::TRANSPARENT
            },
        )
        .hover(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press(move |host: &mut S, _tx: &mut rune::Tx| {
            let st = l(host);
            st.select(StudioSelection::Builtin(target));
            if is_narrow {
                st.narrow_tab = StudioNarrowTab::Inspector;
            }
        })
        .child(
            text(label)
                .font(if selected {
                    theme.caption_strong
                } else {
                    theme.detail
                })
                .color(if selected { theme.ink } else { theme.muted })
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .child(
            text(token)
                .font(theme.mono_xs)
                .color(theme.muted.alpha(0.8))
                .shrink_by(0.0)
                .a11y_hidden(),
        );
    if modified {
        item = item.child(
            el().size(6.0, 6.0)
                .shrink_by(0.0)
                .radius(3.0)
                .fill(theme.accent),
        );
    }
    item
}

const fn builtin_token_summary(target: SyntaxStyleTarget) -> &'static str {
    match target {
        SyntaxStyleTarget::Paragraph => "Aa",
        SyntaxStyleTarget::Strong => "**b**",
        SyntaxStyleTarget::Emphasis => "*i*",
        SyntaxStyleTarget::InlineCode => "`c`",
        SyntaxStyleTarget::Link => "[a]",
        SyntaxStyleTarget::Strikethrough => "~~s~~",
        SyntaxStyleTarget::Highlight => "==h==",
        SyntaxStyleTarget::H1 => "#",
        SyntaxStyleTarget::H2 => "##",
        SyntaxStyleTarget::H3 => "###",
        SyntaxStyleTarget::Quote => ">",
        SyntaxStyleTarget::Callout => "[!]",
        SyntaxStyleTarget::CodeBlock => "```",
        SyntaxStyleTarget::Table => "| |",
        SyntaxStyleTarget::MathBlock => "$$",
    }
}

fn custom_rules_section<S: 'static>(
    studio: &SyntaxStudioState,
    theme: WorkbenchTheme,
    is_narrow: bool,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let inline_entries = studio.merged_inline_entries();
    let block_entries = studio.merged_block_entries();

    let mut sec = col()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .pt(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.6))
        .child(
            text(tr("syntax_studio.custom_rules_title"))
                .font(theme.caption_strong)
                .color(theme.ink)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );

    if inline_entries.is_empty() && block_entries.is_empty() {
        return sec.child(
            text(tr("syntax_studio.custom_rules_empty"))
                .font(theme.micro)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
    }

    for (group_key, list_key, title_key, entries) in [
        (
            "syntax-studio-custom-inline-group",
            "syntax-studio-custom-inline-list",
            "syntax_studio.custom_inline_group",
            &inline_entries,
        ),
        (
            "syntax-studio-custom-block-group",
            "syntax-studio-custom-block-list",
            "syntax_studio.custom_block_group",
            &block_entries,
        ),
    ] {
        if entries.is_empty() {
            continue;
        }
        let mut list = col().key(list_key).w_full().min_w(0.0).gap(4.0);
        for (idx, entry) in entries.iter().enumerate() {
            list = list.child(custom_rule_row(
                studio, entry, idx, theme, is_narrow, lens, dispatch,
            ));
        }
        sec = sec.child(
            col()
                .key(group_key)
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(tr(title_key))
                        .font(theme.micro)
                        .color(theme.muted)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                )
                .child(list),
        );
    }

    sec
}

fn custom_rule_row<S: 'static>(
    studio: &SyntaxStudioState,
    entry: &LibraryRuleEntry,
    idx: usize,
    theme: WorkbenchTheme,
    is_narrow: bool,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let selected = match &studio.selection {
        StudioSelection::CustomInline { id, .. } if entry.is_inline => {
            id.eq_ignore_ascii_case(&entry.id)
        }
        StudioSelection::CustomBlock { id, .. } if !entry.is_inline => {
            id.eq_ignore_ascii_case(&entry.id)
        }
        _ => false,
    };
    let editable_in_scope = match studio.scope {
        StudioScope::Global => {
            matches!(
                entry.provenance,
                RuleProvenance::Global | RuleProvenance::WorkspaceOverride
            )
        }
        StudioScope::Workspace => {
            matches!(
                entry.provenance,
                RuleProvenance::Workspace | RuleProvenance::WorkspaceOverride
            )
        }
    };
    let display_name = if entry.name.trim().is_empty() {
        entry.id.clone()
    } else {
        entry.name.clone()
    };
    let kind_slug = if entry.is_inline { "inline" } else { "block" };
    let row_key = format!("syntax-studio-rule-{kind_slug}-{}", entry.id);

    let (prov_label, prov_tone) = match entry.provenance {
        RuleProvenance::Global => (tr("syntax_studio.provenance_global"), Tone::Subtle),
        RuleProvenance::Workspace => (tr("syntax_studio.provenance_workspace"), Tone::Accent),
        RuleProvenance::WorkspaceOverride => (
            tr("syntax_studio.provenance_workspace_override"),
            Tone::Warning,
        ),
    };

    let l_sel = Rc::clone(lens);
    let sel_id = entry.id.clone();
    let is_inline = entry.is_inline;

    let mut meta_row = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(4.0)
        .child(
            text(entry.summary.clone())
                .font(theme.mono_xs)
                .color(theme.accent)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .child(status_badge(prov_label, prov_tone, theme));
    if !entry.enabled {
        meta_row = meta_row.child(status_badge(
            tr("syntax_studio.rule_disabled_badge"),
            Tone::Neutral,
            theme,
        ));
    }
    if entry.has_error {
        meta_row = meta_row.child(status_badge(
            tr("syntax_studio.rule_error_badge"),
            Tone::Danger,
            theme,
        ));
    }

    let select_btn = col()
        .key(row_key)
        .role("option")
        .label(display_name.clone())
        .a11y_selected(selected)
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .cursor(Cursor::Pointer)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press(move |host: &mut S, _tx: &mut rune::Tx| {
            let st = l_sel(host);
            st.select(if is_inline {
                StudioSelection::CustomInline {
                    id: sel_id.clone(),
                    fallback_idx: idx,
                }
            } else {
                StudioSelection::CustomBlock {
                    id: sel_id.clone(),
                    fallback_idx: idx,
                }
            });
            if is_narrow {
                st.narrow_tab = StudioNarrowTab::Inspector;
            }
        })
        .child(
            text(display_name)
                .font(if selected {
                    theme.caption_strong
                } else {
                    theme.detail
                })
                .color(if selected { theme.ink } else { theme.muted })
                .w_full()
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .child(meta_row);

    let mut card_row = row()
        .key(format!("syntax-studio-rule-card-{kind_slug}-{}", entry.id))
        .w_full()
        .min_w(0.0)
        .items_start()
        .gap(4.0)
        .px(8.0)
        .py(6.0)
        .radius(6.0)
        .fill(if selected {
            theme.active_tab
        } else {
            theme.paper.alpha(if theme.dark { 0.35 } else { 0.6 })
        })
        .border(
            1.0,
            if entry.has_error {
                theme.error.alpha(0.75)
            } else if selected {
                theme.accent.alpha(0.55)
            } else {
                theme.rule.alpha(0.5)
            },
        )
        .child(select_btn);

    if editable_in_scope {
        let (l_tog, d_tog, tog_id) = (Rc::clone(lens), Rc::clone(dispatch), entry.id.clone());
        let (l_del, d_del, del_id) = (Rc::clone(lens), Rc::clone(dispatch), entry.id.clone());
        let glyph = if entry.enabled { "●" } else { "○" };
        let tog_color = if entry.enabled {
            theme.accent
        } else {
            theme.muted
        };
        card_row = card_row
            .child(mini_rule_btn(
                format!("syntax-studio-toggle-{kind_slug}-{}", entry.id),
                tr("syntax_studio.field_enabled"),
                glyph,
                tog_color,
                theme.hover,
                theme,
                move |host: &mut S, tx| {
                    if l_tog(host).toggle_custom_rule_by_id(is_inline, &tog_id) {
                        d_tog(host, StudioHostAction::PreviewChanged, Some(tx));
                    }
                },
            ))
            .child(mini_rule_btn(
                format!("syntax-studio-delete-{kind_slug}-{}", entry.id),
                tr("syntax_studio.delete_rule"),
                "×",
                theme.muted,
                theme.error.alpha(0.16),
                theme,
                move |host: &mut S, tx| {
                    if l_del(host).delete_custom_rule_by_id(is_inline, &del_id) {
                        d_del(host, StudioHostAction::PreviewChanged, Some(tx));
                    }
                },
            ));
    }

    card_row
}

#[allow(clippy::too_many_arguments)]
fn mini_rule_btn<S: 'static>(
    key: String,
    label: String,
    glyph: &'static str,
    ink: Color,
    hover_bg: Color,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S, &mut rune::Tx) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .shrink_by(0.0)
        .size(20.0, 20.0)
        .center()
        .radius(4.0)
        .cursor(Cursor::Pointer)
        .hover(hover_bg)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press(on_press)
        .child(text(glyph).font(theme.micro).color(ink).a11y_hidden())
}

fn add_preset_bar<S: 'static>(
    theme: WorkbenchTheme,
    is_narrow: bool,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let mut chips = row().w_full().min_w(0.0).flex_wrap().gap(5.0);
    for (key, label_key, tone, block_preset) in [
        (
            STUDIO_ADD_INLINE_KEY,
            "syntax_studio.add_inline",
            Tone::Accent,
            None,
        ),
        (
            STUDIO_ADD_FOLD_KEY,
            "syntax_studio.add_fold",
            Tone::Subtle,
            Some(CustomBlockPreset::Fold),
        ),
        (
            STUDIO_ADD_CARD_KEY,
            "syntax_studio.add_card",
            Tone::Subtle,
            Some(CustomBlockPreset::Card),
        ),
        (
            STUDIO_ADD_COLUMNS_KEY,
            "syntax_studio.add_columns",
            Tone::Subtle,
            Some(CustomBlockPreset::Columns),
        ),
    ] {
        let l = Rc::clone(lens);
        let d = Rc::clone(dispatch);
        chips = chips.child(action_chip_tx(
            key,
            tr(label_key),
            tone,
            false,
            false,
            theme,
            move |host: &mut S, tx| {
                let st = l(host);
                match block_preset {
                    None => st.add_custom_inline_preset(),
                    Some(p) => st.add_custom_block_preset(p),
                }
                if is_narrow {
                    st.narrow_tab = StudioNarrowTab::Inspector;
                }
                d(host, StudioHostAction::PreviewChanged, Some(tx));
            },
        ));
    }

    col()
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .gap(5.0)
        .fill(theme.raised)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.75))
        .child(
            text(tr("syntax_studio.add_rule_heading"))
                .font(theme.micro)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .child(chips)
}
