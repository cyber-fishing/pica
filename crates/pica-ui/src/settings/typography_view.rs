//! Three-column Settings -> Typography layout: centered live Markdown paper
//! preview beside an independently scrollable metrics inspector, with a vertical
//! stacked fallback for compact windows (`width < 960px`).

use std::rc::Rc;

use pica_settings::{HeadingBadgeMode, LiveLineNumbersMode, Settings, TypographySettings};
use rune::{El, ScrollSpec, TextStyle, col, el, row, text};

use crate::i18n::tr;
use crate::setting_item::{self, SettingItemMeta};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::button_base;

use super::forms::TypographyField;
use super::panel::SettingsPanel;
use super::view::{PanelLens, section_heading};
use super::{
    SETTINGS_BODY_KEY, SETTINGS_LOAD_NOTICE_KEY, TYPOGRAPHY_SAMPLE, TYPOGRAPHY_SAMPLE_KEY,
};

pub(super) const TYPOGRAPHY_PREVIEW_PANE_KEY: &str = "settings-typography-preview-pane";
const TYPOGRAPHY_PREVIEW_SCROLL_KEY: &str = "settings-typography-preview-scroll";
const TYPOGRAPHY_GUIDES_TOGGLE_KEY: &str = "settings-typography-guides-toggle";
const TYPOGRAPHY_RESET_KEY: &str = "settings-typography-reset";

const TEXT_FIELDS: [TypographyField; 3] = [
    TypographyField::FontSize,
    TypographyField::LineHeight,
    TypographyField::LetterSpacing,
];

const PAGE_FIELDS: [TypographyField; 4] = [
    TypographyField::ParagraphSpacing,
    TypographyField::LeafSpacing,
    TypographyField::PageMargin,
    TypographyField::MaxLineWidth,
];

pub(super) fn typography_wide_view<S: 'static>(
    panel: &SettingsPanel,
    applied: &Settings,
    theme: WorkbenchTheme,
    width: f32,
    short: bool,
    lens: PanelLens<S>,
) -> El {
    let typo = &applied.typography;
    let kit = theme.kit();
    let preview_pane = col()
        .key(TYPOGRAPHY_PREVIEW_PANE_KEY)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(preview_header(panel, typo, theme, short, Rc::clone(&lens)))
        .child(
            rune_kit::scroll_bar(
                &kit,
                TYPOGRAPHY_PREVIEW_SCROLL_KEY,
                "settings-typography-preview-scrollbar",
                col()
                    .key(TYPOGRAPHY_PREVIEW_SCROLL_KEY)
                    .w_full()
                    .min_w(0.0)
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll(ScrollSpec::default())
                    .fill(theme.canvas.alpha(0.45))
                    .px(if width >= 1260.0 { 22.0 } else { 14.0 })
                    .py(if short { 14.0 } else { 20.0 })
                    .items_center()
                    .child(paper_sheet(
                        typo,
                        theme,
                        panel.typography_preview_guides,
                        if width >= 1260.0 {
                            typo.page_margin
                        } else {
                            typo.page_margin.min(40.0)
                        },
                        false,
                    )),
            )
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0),
        );

    let inspector_width = if width >= 1260.0 { 324.0 } else { 292.0 };
    let mut controls_body = col()
        .key(SETTINGS_BODY_KEY)
        .role("region")
        .label(tr("settings.title"))
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .px(16.0)
        .py(16.0)
        .gap(16.0)
        .scroll(ScrollSpec::default())
        .child(field_group(
            tr("settings.typography_group_text"),
            &TEXT_FIELDS,
            panel,
            theme,
            Rc::clone(&lens),
            120.0,
        ))
        .child(divider(theme))
        .child(field_group(
            tr("settings.typography_group_page"),
            &PAGE_FIELDS,
            panel,
            theme,
            Rc::clone(&lens),
            120.0,
        ))
        .child(divider(theme))
        .child(crate::style_customizer::font_families_section(
            panel,
            theme,
            Rc::clone(&lens),
        ))
        .child(divider(theme))
        .child(margin_group(panel, theme, Rc::clone(&lens)))
        .child(crate::style_customizer::syntax_studio_typography_link_card(
            theme, lens,
        ));
    if let Some(notice) = panel.notice() {
        controls_body = controls_body.child(
            text(notice.message)
                .key(SETTINGS_LOAD_NOTICE_KEY)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }

    let inspector_pane = col()
        .w(inspector_width)
        .shrink_by(0.0)
        .h_full()
        .min_h(0.0)
        .border_sides([0.0, 0.0, 0.0, 1.0], theme.rule.alpha(0.5))
        .fill(theme.paper)
        .child(
            rune_kit::scroll_bar(&kit, SETTINGS_BODY_KEY, "settings-scrollbar", controls_body)
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0),
        );

    row()
        .key("settings-card-typography")
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .child(preview_pane)
        .child(inspector_pane)
}

pub(super) fn typography_compact_view<S: 'static>(
    panel: &SettingsPanel,
    applied: &Settings,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let typo = &applied.typography;
    let reset_lens = Rc::clone(&lens);
    let header = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_start()
        .justify_between()
        .gap(10.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(section_heading(tr("settings.section_typography"), theme))
                .child(
                    text(tr("settings.section_typography_description"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                ),
        )
        .child(reset_button(theme, reset_lens));

    col()
        .key("settings-card-typography")
        .w_full()
        .min_w(0.0)
        .gap(18.0)
        .child(header)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .py(12.0)
                .radius(10.0)
                .fill(theme.canvas.alpha(0.45))
                .items_center()
                .child(paper_sheet(
                    typo,
                    theme,
                    panel.typography_preview_guides,
                    typo.page_margin.min(24.0),
                    true,
                )),
        )
        .child(field_group(
            tr("settings.typography_group_text"),
            &TEXT_FIELDS,
            panel,
            theme,
            Rc::clone(&lens),
            132.0,
        ))
        .child(divider(theme))
        .child(field_group(
            tr("settings.typography_group_page"),
            &PAGE_FIELDS,
            panel,
            theme,
            Rc::clone(&lens),
            132.0,
        ))
        .child(divider(theme))
        .child(crate::style_customizer::font_families_section(
            panel,
            theme,
            Rc::clone(&lens),
        ))
        .child(divider(theme))
        .child(margin_group(panel, theme, Rc::clone(&lens)))
        .child(crate::style_customizer::syntax_studio_typography_link_card(
            theme, lens,
        ))
}

fn preview_header<S: 'static>(
    panel: &SettingsPanel,
    typo: &TypographySettings,
    theme: WorkbenchTheme,
    short: bool,
    lens: PanelLens<S>,
) -> El {
    let summary = format!(
        "{:.0}px · {:.2}× · {:.0}px",
        typo.font_size, typo.line_height, typo.max_line_width
    );
    let guides_on = panel.typography_preview_guides;
    let guides_lens = Rc::clone(&lens);
    let guides_btn = button_base(
        TYPOGRAPHY_GUIDES_TOGGLE_KEY,
        tr("settings.typography_guides"),
        theme,
    )
    .checked(guides_on)
    .help(tr("settings.typography_guides_tooltip"))
    .h(26.0)
    .px(9.0)
    .shrink_by(0.0)
    .center()
    .radius(6.0)
    .fill(if guides_on {
        theme.active_tab
    } else {
        theme.sunken
    })
    .border(
        1.0,
        if guides_on {
            theme.accent.alpha(0.45)
        } else {
            theme.rule.alpha(0.5)
        },
    )
    .on_press(move |host: &mut S, _tx: &mut rune::Tx| {
        guides_lens(host).toggle_typography_preview_guides();
    })
    .child(
        text(tr("settings.typography_guides"))
            .font(if guides_on {
                theme.caption_strong
            } else {
                theme.caption
            })
            .color(if guides_on { theme.ink } else { theme.muted })
            .shrink_by(0.0)
            .a11y_hidden(),
    );

    row()
        .w_full()
        .min_w(0.0)
        .px(18.0)
        .py(if short { 10.0 } else { 12.0 })
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .child(section_heading(tr("settings.section_typography"), theme))
                .child(
                    row()
                        .px(6.0)
                        .py(2.0)
                        .radius(4.0)
                        .fill(theme.sunken)
                        .shrink_by(0.0)
                        .child(
                            text(summary)
                                .font(theme.mono_xs)
                                .color(theme.muted)
                                .shrink_by(0.0),
                        ),
                ),
        )
        .child(
            row()
                .shrink_by(0.0)
                .items_center()
                .gap(6.0)
                .child(guides_btn)
                .child(reset_button(theme, lens)),
        )
}

fn reset_button<S: 'static>(theme: WorkbenchTheme, lens: PanelLens<S>) -> El {
    button_base(TYPOGRAPHY_RESET_KEY, tr("settings.typography_reset"), theme)
        .h(26.0)
        .px(9.0)
        .shrink_by(0.0)
        .center()
        .radius(6.0)
        .fill(theme.sunken)
        .border(1.0, theme.rule.alpha(0.5))
        .on_press(move |host: &mut S, _tx: &mut rune::Tx| {
            lens(host).reset_typography_defaults();
        })
        .child(
            text(tr("settings.typography_reset"))
                .font(theme.caption)
                .color(theme.muted)
                .shrink_by(0.0)
                .a11y_hidden(),
        )
}

fn paper_sheet(
    typo: &TypographySettings,
    theme: WorkbenchTheme,
    show_guides: bool,
    effective_margin: f32,
    compact: bool,
) -> El {
    let mut column = col()
        .w_full()
        .max_w(typo.max_line_width)
        .min_w(0.0)
        .gap(typo.paragraph_spacing.max(0.0));
    if show_guides {
        column = column
            .border_sides([0.0, 1.0, 0.0, 1.0], theme.accent.alpha(0.24))
            .px(8.0);
    }

    let h1_size = (typo.font_size * 1.5).round();
    let h1_style = TextStyle::new(h1_size, 680.0)
        .lh((h1_size * typo.line_height.min(1.45)).round())
        .tracking(typo.letter_spacing);
    column = column.child(preview_block_row(
        1,
        Some(1),
        heading_content(
            tr("settings.typography_sample_h1"),
            "H1",
            h1_style,
            typo.heading_badge,
            theme,
        ),
        typo,
        theme,
    ));

    column = column.child(preview_block_row(
        3,
        None,
        text(TYPOGRAPHY_SAMPLE)
            .key(TYPOGRAPHY_SAMPLE_KEY)
            .font(theme.body)
            .color(theme.ink)
            .w_full()
            .min_w(0.0)
            .wrap_anywhere(),
        typo,
        theme,
    ));

    if !compact {
        let h2_size = (typo.font_size * 1.22).round();
        let h2_style = TextStyle::new(h2_size, 620.0)
            .lh((h2_size * typo.line_height.min(1.5)).round())
            .tracking(typo.letter_spacing);
        column = column.child(preview_block_row(
            6,
            Some(2),
            heading_content(
                tr("settings.typography_sample_h2"),
                "H2",
                h2_style,
                typo.heading_badge,
                theme,
            ),
            typo,
            theme,
        ));
    }

    let list_items: &[&str] = if compact {
        &[
            "settings.typography_sample_list_1",
            "settings.typography_sample_list_2",
        ]
    } else {
        &[
            "settings.typography_sample_list_1",
            "settings.typography_sample_list_2",
            "settings.typography_sample_list_3",
        ]
    };
    let mut list = col().w_full().min_w(0.0).gap(typo.leaf_spacing.max(0.0));
    for key in list_items {
        list = list.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_start()
                .gap(8.0)
                .child(
                    text("•")
                        .font(theme.body)
                        .color(theme.accent)
                        .shrink_by(0.0)
                        .a11y_hidden(),
                )
                .child(
                    text(tr(key))
                        .font(theme.body)
                        .color(theme.ink)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap_anywhere(),
                ),
        );
    }
    column = column.child(preview_block_row(
        if compact { 6 } else { 8 },
        None,
        list,
        typo,
        theme,
    ));

    let code_size = (typo.font_size * 0.88).max(11.0);
    let code_style = TextStyle::new(code_size, 400.0)
        .lh((code_size * typo.line_height).round())
        .tracking(typo.letter_spacing)
        .mono();
    let snippet = format!(
        "let font_size = {:.1};\nlet line_height = {:.2};\nlet max_width = {:.0};",
        typo.font_size, typo.line_height, typo.max_line_width
    );
    column = column.child(preview_block_row(
        if compact { 9 } else { 12 },
        None,
        col()
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(9.0)
            .radius(7.0)
            .fill(theme.sunken)
            .border(1.0, theme.rule.alpha(0.5))
            .child(
                text(snippet)
                    .font(code_style)
                    .color(theme.ink)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            ),
        typo,
        theme,
    ));

    if !compact {
        column = column.child(preview_block_row(
            17,
            None,
            col()
                .w_full()
                .min_w(0.0)
                .border_sides([0.0, 0.0, 0.0, 3.0], theme.accent.alpha(0.65))
                .pl(12.0)
                .child(
                    text(tr("settings.typography_sample_quote"))
                        .font(theme.body)
                        .color(theme.muted)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                ),
            typo,
            theme,
        ));
    }

    col()
        .w_full()
        .min_w(0.0)
        .px(effective_margin.max(0.0))
        .py(if compact { 16.0 } else { 20.0 })
        .radius(10.0)
        .fill(theme.paper)
        .border(1.0, theme.rule.alpha(0.55))
        .items_center()
        .child(column)
}

fn heading_content(
    title: String,
    badge: &'static str,
    style: TextStyle,
    badge_mode: HeadingBadgeMode,
    theme: WorkbenchTheme,
) -> El {
    let heading_text = text(title)
        .font(style)
        .color(theme.ink)
        .grow(1.0)
        .min_w(0.0)
        .wrap_anywhere();
    if badge_mode != HeadingBadgeMode::Trailing {
        return col().w_full().min_w(0.0).child(heading_text);
    }
    row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(heading_text)
        .child(heading_pill(badge, theme))
}

fn heading_pill(badge: &'static str, theme: WorkbenchTheme) -> El {
    row()
        .px(4.0)
        .py(1.0)
        .radius(3.0)
        .fill(theme.sunken)
        .shrink_by(0.0)
        .a11y_hidden()
        .child(
            text(badge)
                .font(theme.micro)
                .color(theme.muted)
                .shrink_by(0.0),
        )
}

fn preview_block_row(
    line_no: usize,
    heading_level: Option<u8>,
    content: El,
    typo: &TypographySettings,
    theme: WorkbenchTheme,
) -> El {
    let show_line_nums = typo.live_line_numbers != LiveLineNumbersMode::Off;
    let merged_badge =
        heading_level.filter(|_| typo.heading_badge == HeadingBadgeMode::MergedMargin);
    if !show_line_nums && merged_badge.is_none() {
        return content;
    }
    let gutter_child = if let Some(level) = merged_badge {
        heading_pill(if level == 1 { "H1" } else { "H2" }, theme)
    } else {
        let alpha = match typo.live_line_numbers {
            LiveLineNumbersMode::SubtleAlways => 0.45,
            LiveLineNumbersMode::FocusHover => 0.24,
            LiveLineNumbersMode::Off => 0.0,
        };
        text(line_no.to_string())
            .font(theme.mono_xs)
            .color(theme.muted.alpha(alpha))
            .shrink_by(0.0)
            .a11y_hidden()
    };
    row()
        .w_full()
        .min_w(0.0)
        .items_start()
        .gap(8.0)
        .child(
            row()
                .w(30.0)
                .shrink_by(0.0)
                .justify_end()
                .pt(2.0)
                .child(gutter_child),
        )
        .child(col().grow(1.0).min_w(0.0).child(content))
}

fn field_group<S: 'static>(
    title: String,
    fields: &[TypographyField],
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
    input_width: f32,
) -> El {
    let mut group = col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(group_label(title, theme));
    for &field in fields {
        let edit_lens = Rc::clone(&lens);
        let change_lens = Rc::clone(&lens);
        let commit_lens = Rc::clone(&lens);
        group = group.child(setting_item::number_item(
            SettingItemMeta::new(field.key(), field.label()),
            panel.number_state(field),
            None,
            field.spec().width(input_width),
            theme,
            move |host| edit_lens(host).number_state_mut(field),
            move |host, value, _tx| {
                if value.is_some() {
                    change_lens(host).preview_draft();
                }
            },
            move |host, value, _tx| {
                if value.is_some() {
                    commit_lens(host).preview_draft();
                }
            },
        ));
    }
    group
}

fn margin_group<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(group_label(tr("settings.typography_group_margin"), theme))
        .child(super::typography_rail::margin_rail_controls(
            panel, theme, lens,
        ))
}

fn group_label(label: String, theme: WorkbenchTheme) -> El {
    text(label)
        .font(theme.label_sm)
        .color(theme.muted)
        .w_full()
        .min_w(0.0)
        .wrap_anywhere()
}

fn divider(theme: WorkbenchTheme) -> El {
    el().w_full().h(1.0).fill(theme.rule.alpha(0.45))
}
