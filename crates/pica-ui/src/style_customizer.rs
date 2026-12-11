//! Rune-native Appearance Accent Palette picker & Syntax Block Style Studio
//! mounted inside Settings → Appearance and Settings → Typography.
//!
//! Every edit previews live through [`SettingsPanel::update_styles`] and passes
//! through [`DocumentStyleSheet`] so the live preview card and every open editor
//! tab stay mathematically overlap-proof.

use std::rc::Rc;

use pica_settings::{
    AccentPalette, BLOCK_BORDER_BOTTOM_MAX, BLOCK_BORDER_LEFT_MAX, BLOCK_FONT_SCALE_MAX,
    BLOCK_FONT_SCALE_MIN, BLOCK_MARGIN_MAX, BLOCK_PADDING_X_MAX, BLOCK_PADDING_Y_MAX,
    BLOCK_RADIUS_MAX, BlockStyleOverride, INLINE_FONT_SCALE_MAX, INLINE_FONT_SCALE_MIN,
    InlineStyleOverride, StylePresetId, SyntaxStylesSettings,
};
use rune::{Color, Cursor, El, ScrollSpec, Span, TextStyle, col, el, row, text, text_input};

/// Which color property slot on the selected syntax target a custom HEX input edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum StyleColorSlot {
    Foreground,
    Background,
    Accent,
}

impl StyleColorSlot {
    pub(crate) const fn slug(self) -> &'static str {
        match self {
            Self::Foreground => "fg",
            Self::Background => "bg",
            Self::Accent => "accent",
        }
    }
}

use crate::i18n::tr;
use crate::layout_engine::DocumentStyleSheet;
use crate::settings::{PanelLens, SettingsPanel};
use crate::theme::{WorkbenchTheme, accent_color, focus_color, resolve_color_spec};

/// Which syntax element is currently selected in the Syntax Block Style Studio.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum SyntaxStyleTarget {
    Paragraph,
    #[default]
    Strong,
    Emphasis,
    InlineCode,
    Link,
    Strikethrough,
    Highlight,
    H1,
    H2,
    H3,
    Quote,
    Callout,
    CodeBlock,
    Table,
    MathBlock,
}

impl SyntaxStyleTarget {
    pub(crate) const PAGE_GROUP: [Self; 1] = [Self::Paragraph];
    pub(crate) const HEADING_GROUP: [Self; 3] = [Self::H1, Self::H2, Self::H3];
    pub(crate) const BLOCK_GROUP: [Self; 5] = [
        Self::Quote,
        Self::Callout,
        Self::CodeBlock,
        Self::Table,
        Self::MathBlock,
    ];
    pub(crate) const INLINE_GROUP: [Self; 6] = [
        Self::Strong,
        Self::Emphasis,
        Self::InlineCode,
        Self::Highlight,
        Self::Link,
        Self::Strikethrough,
    ];

    pub(crate) const fn is_inline(self) -> bool {
        matches!(
            self,
            Self::Strong
                | Self::Emphasis
                | Self::InlineCode
                | Self::Link
                | Self::Strikethrough
                | Self::Highlight
        )
    }

    pub(crate) const fn key_slug(self) -> &'static str {
        match self {
            Self::Paragraph => "paragraph",
            Self::Strong => "strong",
            Self::Emphasis => "emphasis",
            Self::InlineCode => "inline-code",
            Self::Link => "link",
            Self::Strikethrough => "strikethrough",
            Self::Highlight => "highlight",
            Self::H1 => "h1",
            Self::H2 => "h2",
            Self::H3 => "h3",
            Self::Quote => "quote",
            Self::Callout => "callout",
            Self::CodeBlock => "code-block",
            Self::Table => "table",
            Self::MathBlock => "math-block",
        }
    }

    pub(crate) fn label(self) -> String {
        tr(match self {
            Self::Paragraph => "settings.style_target_paragraph",
            Self::Strong => "settings.style_target_strong",
            Self::Emphasis => "settings.style_target_emphasis",
            Self::InlineCode => "settings.style_target_inline_code",
            Self::Link => "settings.style_target_link",
            Self::Strikethrough => "settings.style_target_strikethrough",
            Self::Highlight => "settings.style_target_highlight",
            Self::H1 => "settings.style_target_h1",
            Self::H2 => "settings.style_target_h2",
            Self::H3 => "settings.style_target_h3",
            Self::Quote => "settings.style_target_quote",
            Self::Callout => "settings.style_target_callout",
            Self::CodeBlock => "settings.style_target_code_block",
            Self::Table => "settings.style_target_table",
            Self::MathBlock => "settings.style_target_math_block",
        })
    }

    pub(crate) fn inline_mut(
        self,
        s: &mut SyntaxStylesSettings,
    ) -> Option<&mut InlineStyleOverride> {
        match self {
            Self::Strong => Some(&mut s.strong),
            Self::Emphasis => Some(&mut s.emphasis),
            Self::InlineCode => Some(&mut s.inline_code),
            Self::Link => Some(&mut s.link),
            Self::Strikethrough => Some(&mut s.strikethrough),
            Self::Highlight => Some(&mut s.highlight),
            _ => None,
        }
    }

    pub(crate) fn inline_ref(self, s: &SyntaxStylesSettings) -> Option<&InlineStyleOverride> {
        match self {
            Self::Strong => Some(&s.strong),
            Self::Emphasis => Some(&s.emphasis),
            Self::InlineCode => Some(&s.inline_code),
            Self::Link => Some(&s.link),
            Self::Strikethrough => Some(&s.strikethrough),
            Self::Highlight => Some(&s.highlight),
            _ => None,
        }
    }

    pub(crate) fn block_mut(self, s: &mut SyntaxStylesSettings) -> Option<&mut BlockStyleOverride> {
        match self {
            Self::Paragraph => Some(&mut s.paragraph),
            Self::H1 => Some(&mut s.h1),
            Self::H2 => Some(&mut s.h2),
            Self::H3 => Some(&mut s.h3),
            Self::Quote => Some(&mut s.quote),
            Self::Callout => Some(&mut s.callout),
            Self::CodeBlock => Some(&mut s.code_block),
            Self::Table => Some(&mut s.table),
            Self::MathBlock => Some(&mut s.math_block),
            _ => None,
        }
    }

    pub(crate) fn block_ref(self, s: &SyntaxStylesSettings) -> Option<&BlockStyleOverride> {
        match self {
            Self::Paragraph => Some(&s.paragraph),
            Self::H1 => Some(&s.h1),
            Self::H2 => Some(&s.h2),
            Self::H3 => Some(&s.h3),
            Self::Quote => Some(&s.quote),
            Self::Callout => Some(&s.callout),
            Self::CodeBlock => Some(&s.code_block),
            Self::Table => Some(&s.table),
            Self::MathBlock => Some(&s.math_block),
            _ => None,
        }
    }
}

const ACCENT_META: [(AccentPalette, &str, &str); 6] = [
    (
        AccentPalette::Indigo,
        "settings-accent-indigo",
        "settings.accent_indigo",
    ),
    (
        AccentPalette::Amber,
        "settings-accent-amber",
        "settings.accent_amber",
    ),
    (
        AccentPalette::Coral,
        "settings-accent-coral",
        "settings.accent_coral",
    ),
    (
        AccentPalette::Violet,
        "settings-accent-violet",
        "settings.accent_violet",
    ),
    (
        AccentPalette::Cyan,
        "settings-accent-cyan",
        "settings.accent_cyan",
    ),
    (
        AccentPalette::Graphite,
        "settings-accent-graphite",
        "settings.accent_graphite",
    ),
];

const COLOR_CHIPS: [(Option<&str>, &str); 9] = [
    (None, "settings.style_default"),
    (Some("accent"), "settings.accent_title"),
    (Some("amber"), "settings.accent_amber"),
    (Some("coral"), "settings.accent_coral"),
    (Some("indigo"), "settings.accent_indigo"),
    (Some("violet"), "settings.accent_violet"),
    (Some("cyan"), "settings.accent_cyan"),
    (Some("rose"), "settings.style_color_rose"),
    (Some("muted"), "settings.style_color_muted"),
];

/// Builds the non-green Accent Palette selector mounted inside Settings → Appearance.
pub(crate) fn accent_picker_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let current = panel.draft().appearance.accent;
    let mut swatches = row().w_full().flex_wrap().gap(8.0).items_center();
    for (palette, key, label_key) in ACCENT_META {
        let selected = palette == current;
        let swatch_color = accent_color(palette, theme.dark);
        let label = tr(label_key);
        let l = Rc::clone(&lens);
        swatches = swatches.child(
            row()
                .key(key)
                .role("radio")
                .label(label.clone())
                .checked(selected)
                .focusable(true)
                .h(30.0)
                .px(10.0)
                .gap(7.0)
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
                        swatch_color.alpha(0.65)
                    } else {
                        theme.rule.alpha(0.75)
                    },
                )
                .hover(theme.hover)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_press_tx(move |host: &mut S, _tx| {
                    l(host).set_accent(palette);
                })
                .child(el().size(11.0, 11.0).radius(6.0).fill(swatch_color))
                .child(
                    text(label)
                        .font(theme.detail)
                        .color(if selected { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
        );
    }

    col()
        .w_full()
        .gap(8.0)
        .pt(6.0)
        .child(
            text(tr("settings.accent_title"))
                .font(TextStyle::new(12.5, 560.0).lh(17.0))
                .color(theme.ink),
        )
        .child(
            text(tr("settings.accent_description"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
        .child(swatches)
}

/// Builds the Body & Monospace Font Family selectors mounted inside Settings → Typography.
pub(crate) fn font_families_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let cur_sans = panel.draft().typography.font_family.as_deref();
    let cur_mono = panel.draft().typography.mono_font_family.as_deref();

    let sans_presets: [(Option<&str>, &str, &str); 4] = [
        (None, "default", "settings.font_preset_default"),
        (Some("Inter"), "inter", "Inter"),
        (
            Some("Georgia, Times New Roman, serif"),
            "serif",
            "settings.font_preset_serif",
        ),
        (
            Some("PingFang SC, Noto Sans CJK SC, sans-serif"),
            "cjk",
            "settings.font_preset_cjk",
        ),
    ];
    let mono_presets: [(Option<&str>, &str, &str); 3] = [
        (None, "default", "settings.font_preset_default"),
        (
            Some("JetBrains Mono, ui-monospace"),
            "jetbrains",
            "settings.font_preset_jetbrains",
        ),
        (
            Some("Menlo, Consolas, ui-monospace"),
            "menlo",
            "settings.font_preset_menlo",
        ),
    ];

    let mut sans_chips = row().w_full().flex_wrap().gap(5.0).items_center();
    for (val, slug, label_key) in sans_presets {
        let selected = cur_sans == val;
        let label = if label_key.starts_with("settings.") {
            tr(label_key)
        } else {
            label_key.to_owned()
        };
        let l = Rc::clone(&lens);
        sans_chips = sans_chips.child(font_preset_chip(
            format!("settings-font-sans-{slug}"),
            label,
            selected,
            theme,
            move |host: &mut S| {
                l(host).set_font_family(val);
            },
        ));
    }

    let mut mono_chips = row().w_full().flex_wrap().gap(5.0).items_center();
    for (val, slug, label_key) in mono_presets {
        let selected = cur_mono == val;
        let label = tr(label_key);
        let l = Rc::clone(&lens);
        mono_chips = mono_chips.child(font_preset_chip(
            format!("settings-font-mono-{slug}"),
            label,
            selected,
            theme,
            move |host: &mut S| {
                l(host).set_mono_font_family(val);
            },
        ));
    }

    let sans_edit_l = Rc::clone(&lens);
    let sans_change_l = Rc::clone(&lens);
    let sans_submit_l = Rc::clone(&lens);
    let sans_input = text_input(panel.font_family_text(), theme.detail)
        .key("settings-font-family-input")
        .role("textbox")
        .label(tr("settings.font_family_sans"))
        .placeholder(tr("settings.font_family_sans_placeholder"), theme.muted)
        .single_line()
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w_full()
        .px(9.0)
        .py(5.0)
        .fill(theme.canvas)
        .outline(1.0, 0.0, theme.rule)
        .radius(6.0)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(move |host| sans_edit_l(host).font_family_edit())
        .on_input_change(move |host, _tx| {
            sans_change_l(host).preview_draft();
        })
        .on_submit(move |host, _tx| {
            sans_submit_l(host).save();
        });

    let mono_edit_l = Rc::clone(&lens);
    let mono_change_l = Rc::clone(&lens);
    let mono_submit_l = Rc::clone(&lens);
    let mono_input = text_input(panel.mono_font_family_text(), theme.detail.mono())
        .key("settings-mono-font-family-input")
        .role("textbox")
        .label(tr("settings.font_family_mono"))
        .placeholder(tr("settings.font_family_mono_placeholder"), theme.muted)
        .single_line()
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w_full()
        .px(9.0)
        .py(5.0)
        .fill(theme.canvas)
        .outline(1.0, 0.0, theme.rule)
        .radius(6.0)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(move |host| mono_edit_l(host).mono_font_family_edit())
        .on_input_change(move |host, _tx| {
            mono_change_l(host).preview_draft();
        })
        .on_submit(move |host, _tx| {
            mono_submit_l(host).save();
        });

    col()
        .key("settings-font-families")
        .w_full()
        .gap(10.0)
        .pt(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.6))
        .child(
            col()
                .w_full()
                .gap(3.0)
                .child(
                    text(tr("settings.font_family_title"))
                        .font(TextStyle::new(12.5, 560.0).lh(17.0))
                        .color(theme.ink),
                )
                .child(
                    text(tr("settings.font_family_description"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    text(tr("settings.font_family_sans"))
                        .font(theme.detail)
                        .color(theme.ink),
                )
                .child(sans_chips)
                .child(sans_input),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    text(tr("settings.font_family_mono"))
                        .font(theme.detail)
                        .color(theme.ink),
                )
                .child(mono_chips)
                .child(mono_input),
        )
}

fn font_preset_chip<S: 'static>(
    key: String,
    label: String,
    selected: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    row()
        .key(key)
        .role("radio")
        .label(label.clone())
        .checked(selected)
        .focusable(true)
        .h(24.0)
        .px(8.0)
        .center()
        .radius(4.0)
        .cursor(Cursor::Pointer)
        .fill(if selected {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if selected {
                theme.accent.alpha(0.6)
            } else {
                theme.rule.alpha(0.55)
            },
        )
        .hover(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(move |host: &mut S, _tx| on_press(host))
        .child(
            text(label)
                .font(TextStyle::new(11.0, if selected { 520.0 } else { 440.0 }).lh(14.0))
                .color(if selected { theme.ink } else { theme.muted })
                .a11y_hidden(),
        )
}

fn preset_label(preset: StylePresetId) -> String {
    tr(match preset {
        StylePresetId::Default => "settings.style_preset_default",
        StylePresetId::Technical => "settings.style_preset_technical",
        StylePresetId::Academic => "settings.style_preset_academic",
        StylePresetId::WarmReading => "settings.style_preset_warm_reading",
        StylePresetId::FocusContrast => "settings.style_preset_focus_contrast",
    })
}

/// Builds the Master-Detail Split Style Studio (Sidebar Module Inspector + Complete
/// Multi-Section Live Document Preview) mounted inside Settings → Typography.
pub(crate) fn syntax_styles_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let sidebar = style_studio_inspector_sidebar(panel, theme, Rc::clone(&lens), true);
    let showcase = live_full_document_showcase(panel, theme, None, 2.0, Rc::clone(&lens));

    col()
        .key("settings-syntax-styles")
        .w_full()
        .min_w(0.0)
        .gap(14.0)
        .pt(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.6))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(10.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(220.0)
                        .gap(3.0)
                        .child(
                            text(tr("settings.syntax_styles_title"))
                                .font(TextStyle::new(13.5, 600.0).lh(19.0))
                                .color(theme.ink),
                        )
                        .child(
                            text(tr("settings.syntax_styles_description"))
                                .font(theme.detail)
                                .color(theme.muted)
                                .wrap_anywhere(),
                        ),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_start()
                .gap(18.0)
                .child(col().w(316.0).min_w(0.0).shrink().child(sidebar))
                .child(col().grow(1.0).min_w(200.0).child(showcase)),
        )
}

/// Builds the dedicated Style Studio Inspector Sidebar (reusable both inside the
/// Settings → Typography Split Studio and docked directly as a right-side workbench
/// sidebar alongside the user's live Markdown document!).
#[allow(clippy::too_many_lines)]
pub(crate) fn style_studio_inspector_sidebar<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
    show_dock_to_workbench_btn: bool,
) -> El {
    let target = panel.selected_syntax_target();
    let draft = panel.draft();
    let styles = &draft.styles;
    let sheet = DocumentStyleSheet::resolve(theme, &draft.typography, styles);

    // 1. Compact Style Presets bar.
    let mut presets_row = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(5.0)
        .items_center();
    for preset in StylePresetId::ALL {
        let active = preset.matches_settings(draft);
        let swatch = accent_color(preset.accent(), theme.dark);
        let label = preset_label(preset);
        let l = Rc::clone(&lens);
        presets_row = presets_row.child(
            row()
                .key(format!("settings-style-preset-{}", preset.slug()))
                .role("button")
                .label(label.clone())
                .focusable(true)
                .h(25.0)
                .px(8.0)
                .gap(5.0)
                .items_center()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .fill(if active {
                    theme.active_tab
                } else {
                    Color::TRANSPARENT
                })
                .border(
                    1.0,
                    if active {
                        swatch.alpha(0.72)
                    } else {
                        theme.rule.alpha(0.55)
                    },
                )
                .hover(theme.hover)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_press_tx(move |host: &mut S, _tx| {
                    l(host).apply_style_preset(preset);
                })
                .child(el().size(7.0, 7.0).radius(4.0).fill(swatch))
                .child(
                    text(label)
                        .font(TextStyle::new(11.0, if active { 550.0 } else { 440.0 }).lh(14.0))
                        .color(if active { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
        );
    }

    // 2. Categorized Module Directory (4 clear groups so you always know where to tune).
    let build_group = |group_title_key: &'static str, items: &[SyntaxStyleTarget]| -> El {
        let mut pills = row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .gap(5.0)
            .items_center();
        for &item in items {
            let active = item == target;
            let modified = item.inline_ref(styles).is_some_and(|i| !i.is_empty())
                || item.block_ref(styles).is_some_and(|b| !b.is_empty());
            let l = Rc::clone(&lens);
            let mut pill = row()
                .key(format!("settings-style-tab-{}", item.key_slug()))
                .role("tab")
                .label(item.label())
                .checked(active)
                .focusable(true)
                .h(25.0)
                .px(8.0)
                .gap(5.0)
                .items_center()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .fill(if active {
                    theme.accent.alpha(if theme.dark { 0.22 } else { 0.12 })
                } else {
                    theme.paper.alpha(if theme.dark { 0.55 } else { 0.85 })
                })
                .border(
                    1.0,
                    if active {
                        theme.accent.alpha(0.65)
                    } else {
                        theme.rule.alpha(0.50)
                    },
                )
                .hover(theme.hover)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_press_tx(move |host: &mut S, _tx| {
                    l(host).select_syntax_target(item);
                })
                .child(
                    text(item.label())
                        .font(TextStyle::new(11.0, if active { 560.0 } else { 440.0 }).lh(14.0))
                        .color(if active { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                );
            if modified {
                pill = pill.child(el().size(5.0, 5.0).radius(3.0).fill(theme.accent));
            }
            pills = pills.child(pill);
        }
        col()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(
                text(tr(group_title_key))
                    .font(TextStyle::new(10.5, 540.0).lh(14.0))
                    .color(theme.muted.alpha(0.85)),
            )
            .child(pills)
    };

    let module_nav = col()
        .w_full()
        .min_w(0.0)
        .gap(9.0)
        .px(11.0)
        .py(10.0)
        .radius(8.0)
        .fill(theme.sunken.alpha(if theme.dark { 0.52 } else { 0.55 }))
        .child(build_group(
            "settings.style_studio_group_page",
            &SyntaxStyleTarget::PAGE_GROUP,
        ))
        .child(build_group(
            "settings.style_studio_group_headings",
            &SyntaxStyleTarget::HEADING_GROUP,
        ))
        .child(build_group(
            "settings.style_studio_group_blocks",
            &SyntaxStyleTarget::BLOCK_GROUP,
        ))
        .child(build_group(
            "settings.style_studio_group_inline",
            &SyntaxStyleTarget::INLINE_GROUP,
        ));

    // 3. Focused Single-Module Step-by-Step Property Inspector.
    let editor_controls = if target == SyntaxStyleTarget::Paragraph {
        page_and_paragraph_controls(panel, styles, &sheet, theme, Rc::clone(&lens))
    } else if target.is_inline() {
        inline_controls(panel, target, styles, &sheet, theme, Rc::clone(&lens))
    } else {
        block_controls(panel, target, styles, &sheet, theme, Rc::clone(&lens))
    };

    let l_reset_one = Rc::clone(&lens);
    let inspector_header = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .pb(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(
            row()
                .min_w(0.0)
                .shrink()
                .gap(6.0)
                .items_center()
                .child(
                    el().size(7.0, 7.0)
                        .shrink_by(0.0)
                        .radius(4.0)
                        .fill(theme.accent),
                )
                .child(
                    text(target.label())
                        .font(TextStyle::new(12.5, 600.0).lh(17.0))
                        .color(theme.ink)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                ),
        )
        .child(small_action_btn(
            "settings-style-reset-one",
            tr("settings.style_reset_one"),
            theme,
            move |host: &mut S| {
                l_reset_one(host).reset_selected_syntax_style();
            },
        ));

    // Explicit "点击查看实时效果" + "应用并保存样式" primary action bar.
    let l_preview_now = Rc::clone(&lens);
    let l_save_now = Rc::clone(&lens);
    let preview_label = tr("settings.style_studio_apply_preview");
    let save_label = tr("settings.style_studio_save_apply");
    let primary_actions = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(8.0)
        .pt(6.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.45))
        .child(
            row()
                .key("style-studio-preview-btn")
                .role("button")
                .label(preview_label.clone())
                .focusable(true)
                .grow(1.0)
                .min_w(116.0)
                .h(28.0)
                .px(10.0)
                .center()
                .radius(6.0)
                .cursor(Cursor::Pointer)
                .fill(theme.hover)
                .border(1.0, theme.accent.alpha(0.45))
                .hover(theme.active_tab)
                .on_press_tx(move |host: &mut S, _tx| {
                    let p = l_preview_now(host);
                    let _ = p.preview_draft();
                })
                .child(
                    text(preview_label)
                        .font(TextStyle::new(11.5, 540.0).lh(15.0))
                        .color(theme.ink)
                        .truncate()
                        .min_w(0.0)
                        .a11y_hidden(),
                ),
        )
        .child(
            row()
                .key("style-studio-save-btn")
                .role("button")
                .label(save_label.clone())
                .focusable(true)
                .grow(1.0)
                .min_w(116.0)
                .h(28.0)
                .px(10.0)
                .center()
                .radius(6.0)
                .cursor(Cursor::Pointer)
                .fill(theme.accent.alpha(if theme.dark { 0.85 } else { 0.92 }))
                .hover(theme.accent)
                .on_press_tx(move |host: &mut S, _tx| {
                    let p = l_save_now(host);
                    let _ = p.save();
                })
                .child(
                    text(save_label)
                        .font(TextStyle::new(11.5, 580.0).lh(15.0))
                        .color(Color::WHITE)
                        .truncate()
                        .min_w(0.0)
                        .a11y_hidden(),
                ),
        );

    let mut inspector_card = col()
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(12.0)
        .gap(11.0)
        .radius(8.0)
        .fill(theme.canvas.alpha(if theme.dark { 0.72 } else { 0.75 }))
        .border(1.0, theme.rule.alpha(0.55))
        .child(inspector_header)
        .child(editor_controls);

    if let Some(hex_err) = panel.style_hex_error() {
        inspector_card = inspector_card.child(
            text(hex_err.to_owned())
                .key("settings-style-hex-error")
                .role("alert")
                .font(theme.detail)
                .color(theme.error)
                .wrap_anywhere(),
        );
    }
    inspector_card = inspector_card.child(primary_actions);

    if show_dock_to_workbench_btn {
        let l_dock = Rc::clone(&lens);
        let dock_label = tr("settings.style_studio_open_sidebar");
        inspector_card = inspector_card.child(
            row()
                .key("style-studio-open-sidebar-btn")
                .role("button")
                .label(dock_label.clone())
                .focusable(true)
                .w_full()
                .h(27.0)
                .px(10.0)
                .center()
                .radius(6.0)
                .cursor(Cursor::Pointer)
                .fill(theme.paper)
                .border(1.0, theme.rule.alpha(0.65))
                .hover(theme.hover)
                .on_press_tx(move |host: &mut S, _tx| {
                    l_dock(host).request_open_style_sidebar();
                })
                .child(
                    text(dock_label)
                        .font(TextStyle::new(11.5, 500.0).lh(15.0))
                        .color(theme.ink)
                        .truncate()
                        .min_w(0.0)
                        .a11y_hidden(),
                ),
        );
    }

    // Secondary TOML / Reset All row.
    let l_copy_toml = Rc::clone(&lens);
    let l_toggle_toml = Rc::clone(&lens);
    let l_reset_all = Rc::clone(&lens);
    let secondary_actions = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .justify_between()
        .gap(6.0)
        .child(small_action_btn_tx(
            "settings-style-copy-toml",
            tr("settings.style_copy_toml"),
            theme,
            move |host: &mut S, tx| {
                let p = l_copy_toml(host);
                let snippet = p.export_style_toml();
                tx.copy(snippet);
                p.set_status_message(tr("settings.style_copied_toml"));
            },
        ))
        .child(small_action_btn(
            "settings-style-toml-toggle",
            tr("settings.style_import_toml"),
            theme,
            move |host: &mut S| {
                l_toggle_toml(host).toggle_style_toml_drawer();
            },
        ))
        .child(small_action_btn(
            "settings-style-reset-all",
            tr("settings.style_reset_all"),
            theme,
            move |host: &mut S| {
                l_reset_all(host).reset_all_syntax_styles();
            },
        ));
    inspector_card = inspector_card.child(secondary_actions);

    if panel.is_style_toml_open() {
        let toml_edit_l = Rc::clone(&lens);
        let toml_apply_l = Rc::clone(&lens);
        let mut drawer = col()
            .key("settings-style-toml-drawer")
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .pt(8.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.5))
            .child(
                text_input(
                    panel.style_toml_text(),
                    TextStyle::new(11.5, 420.0).lh(16.0).mono(),
                )
                .key("settings-style-toml-input")
                .role("textbox")
                .label(tr("settings.style_import_toml"))
                .placeholder(tr("settings.style_import_toml_placeholder"), theme.muted)
                .color(theme.ink)
                .caret(theme.accent, theme.selection)
                .w_full()
                .h(88.0)
                .px(10.0)
                .py(8.0)
                .fill(theme.paper)
                .outline(1.0, 0.0, theme.rule)
                .radius(6.0)
                .scroll(ScrollSpec::default())
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_edit(move |host| toml_edit_l(host).style_toml_edit()),
            );
        if let Some(err) = panel.style_toml_error() {
            drawer = drawer.child(
                text(err.to_owned())
                    .key("settings-style-toml-error")
                    .role("alert")
                    .font(theme.detail)
                    .color(theme.error)
                    .wrap_anywhere(),
            );
        }
        drawer = drawer.child(row().w_full().justify_end().child(small_action_btn(
            "settings-style-toml-apply",
            tr("settings.style_import_toml_apply"),
            theme,
            move |host: &mut S| {
                toml_apply_l(host).import_style_toml();
            },
        )));
        inspector_card = inspector_card.child(drawer);
    }

    col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(5.0)
                .child(
                    text(tr("settings.style_presets_title"))
                        .font(TextStyle::new(11.0, 540.0).lh(15.0))
                        .color(theme.muted),
                )
                .child(presets_row),
        )
        .child(module_nav)
        .child(inspector_card)
}

#[allow(clippy::too_many_lines)]
fn page_and_paragraph_controls<S: 'static>(
    panel: &SettingsPanel,
    styles: &SyntaxStylesSettings,
    sheet: &DocumentStyleSheet,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let typo = &panel.draft().typography;
    let cur_margin = typo.page_margin;
    let cur_max_w = typo.max_line_width;
    let cur_font_sz = typo.font_size;
    let cur_lh = typo.line_height;
    let cur_para_gap = typo.paragraph_spacing;
    let ov = styles.paragraph.clone();

    // Quick page-width presets (`紧凑 680` / `标准 880` / `宽屏 1120` / `铺满 2400`).
    let width_presets: [(f32, f32, &str, &str); 4] = [
        (56.0, 680.0, "compact", "settings.page_width_compact"),
        (44.0, 880.0, "standard", "settings.page_width_standard"),
        (32.0, 1120.0, "wide", "settings.page_width_wide"),
        (20.0, 2400.0, "full", "settings.page_width_full"),
    ];
    let mut preset_pills = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(5.0)
        .items_center();
    for (pm, mw, slug, label_key) in width_presets {
        let active = (cur_max_w - mw).abs() < 24.0;
        let lbl = tr(label_key);
        let l_pre = Rc::clone(&lens);
        preset_pills = preset_pills.child(
            row()
                .key(format!("style-studio-page-preset-{slug}"))
                .role("button")
                .label(lbl.clone())
                .focusable(true)
                .h(23.0)
                .px(8.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(if active {
                    theme.active_tab
                } else {
                    Color::TRANSPARENT
                })
                .border(
                    1.0,
                    if active {
                        theme.accent.alpha(0.6)
                    } else {
                        theme.rule.alpha(0.55)
                    },
                )
                .hover(theme.hover)
                .on_press_tx(move |host: &mut S, _tx| {
                    l_pre(host).set_page_column_geometry(pm, mw, false);
                })
                .child(
                    text(lbl)
                        .font(TextStyle::new(11.0, if active { 540.0 } else { 440.0 }).lh(14.0))
                        .color(if active { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
        );
    }

    let l_pm = Rc::clone(&lens);
    let margin_row = stepper_row(
        "page-margin",
        tr("settings.page_margin"),
        format!("{cur_margin:.0} px"),
        theme,
        move |host: &mut S, dir| {
            let next = (cur_margin + dir * 6.0).clamp(
                pica_settings::PAGE_MARGIN_MIN,
                pica_settings::PAGE_MARGIN_MAX,
            );
            l_pm(host).set_page_column_geometry(next, cur_max_w, false);
        },
    );

    let l_mw = Rc::clone(&lens);
    let width_label = if cur_max_w >= 2000.0 {
        tr("settings.page_width_full")
    } else {
        format!("{cur_max_w:.0} px")
    };
    let max_w_row = stepper_row(
        "max-width",
        tr("settings.max_line_width"),
        width_label,
        theme,
        move |host: &mut S, dir| {
            let next = (cur_max_w + dir * 40.0).clamp(
                pica_settings::MAX_LINE_WIDTH_MIN,
                pica_settings::MAX_LINE_WIDTH_MAX,
            );
            l_mw(host).set_page_column_geometry(cur_margin, next, false);
        },
    );

    let l_fs_edit = Rc::clone(&lens);
    let l_fs_chg = Rc::clone(&lens);
    let l_fs_com = Rc::clone(&lens);
    let fs_row = crate::setting_item::number_item(
        crate::setting_item::SettingItemMeta::new(
            "settings-style-body-size",
            tr("settings.body_font_size"),
        ),
        panel.style_body_font_size_state(),
        Some(f64::from(cur_font_sz)),
        crate::settings::TypographyField::FontSize
            .spec()
            .width(126.0),
        theme,
        move |host: &mut S| l_fs_edit(host).style_body_font_size_state_mut(),
        move |host: &mut S, val, _tx| {
            if let Some(v) = val {
                l_fs_chg(host).update_typography(|t| {
                    t.font_size = (v as f32)
                        .clamp(pica_settings::FONT_SIZE_MIN, pica_settings::FONT_SIZE_MAX);
                });
            }
        },
        move |host: &mut S, val, _tx| {
            if let Some(v) = val {
                l_fs_com(host).update_typography(|t| {
                    t.font_size = (v as f32)
                        .clamp(pica_settings::FONT_SIZE_MIN, pica_settings::FONT_SIZE_MAX);
                });
            }
        },
    );

    let l_lh = Rc::clone(&lens);
    let lh_row = stepper_row(
        "body-lh",
        tr("settings.line_height"),
        format!("{cur_lh:.2}×"),
        theme,
        move |host: &mut S, dir| {
            l_lh(host).update_typography(|t| {
                let next = ((cur_lh + dir * 0.05) * 20.0).round() / 20.0;
                t.line_height = next.clamp(
                    pica_settings::LINE_HEIGHT_MIN,
                    pica_settings::LINE_HEIGHT_MAX,
                );
            });
        },
    );

    let l_pg = Rc::clone(&lens);
    let pg_row = stepper_row(
        "para-gap",
        tr("settings.paragraph_spacing"),
        format!("{cur_para_gap:.0} px"),
        theme,
        move |host: &mut S, dir| {
            l_pg(host).update_typography(|t| {
                t.paragraph_spacing = (cur_para_gap + dir * 2.0).clamp(
                    pica_settings::PARAGRAPH_SPACING_MIN,
                    pica_settings::PARAGRAPH_SPACING_MAX,
                );
            });
        },
    );

    let l_fg = Rc::clone(&lens);
    let fg_row = color_chip_row(
        panel,
        StyleColorSlot::Foreground,
        tr("settings.style_text_color"),
        ov.color.as_deref(),
        theme,
        Rc::clone(&lens),
        move |host: &mut S, val| {
            l_fg(host).update_styles(|s| {
                s.paragraph.color = val;
            });
        },
    );
    let _ = sheet;

    col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(preset_pills)
        .child(margin_row)
        .child(max_w_row)
        .child(fs_row)
        .child(lh_row)
        .child(pg_row)
        .child(fg_row)
}

fn inline_controls<S: 'static>(
    panel: &SettingsPanel,
    target: SyntaxStyleTarget,
    styles: &SyntaxStylesSettings,
    sheet: &DocumentStyleSheet,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let ov = target.inline_ref(styles).cloned().unwrap_or_default();
    let resolved = match target {
        SyntaxStyleTarget::Strong => sheet.strong,
        SyntaxStyleTarget::Emphasis => sheet.emphasis,
        SyntaxStyleTarget::InlineCode => sheet.inline_code,
        SyntaxStyleTarget::Highlight => sheet.highlight,
        SyntaxStyleTarget::Link => sheet.link,
        _ => sheet.strikethrough,
    };

    let l_fg = Rc::clone(&lens);
    let fg_row = color_chip_row(
        panel,
        StyleColorSlot::Foreground,
        tr("settings.style_text_color"),
        ov.color.as_deref(),
        theme,
        Rc::clone(&lens),
        move |host: &mut S, val| {
            l_fg(host).update_styles(|s| {
                if let Some(i) = target.inline_mut(s) {
                    i.color = val;
                }
            });
        },
    );

    let l_bg = Rc::clone(&lens);
    let bg_row = color_chip_row(
        panel,
        StyleColorSlot::Background,
        tr("settings.style_background"),
        ov.background.as_deref(),
        theme,
        Rc::clone(&lens),
        move |host: &mut S, val| {
            l_bg(host).update_styles(|s| {
                if let Some(i) = target.inline_mut(s) {
                    i.background = val;
                }
            });
        },
    );

    let l_scale = Rc::clone(&lens);
    let scale_row = stepper_row(
        "scale",
        tr("settings.style_font_scale"),
        format!("{:.2}×", resolved.font_scale),
        theme,
        move |host: &mut S, dir| {
            l_scale(host).update_styles(|s| {
                if let Some(i) = target.inline_mut(s) {
                    let cur = i.font_scale.unwrap_or(resolved.font_scale);
                    let next = ((cur + dir * 0.05) * 20.0).round() / 20.0;
                    i.font_scale = Some(next.clamp(INLINE_FONT_SCALE_MIN, INLINE_FONT_SCALE_MAX));
                }
            });
        },
    );

    let l_weight = Rc::clone(&lens);
    let weight_row = weight_chip_row(ov.weight, theme, move |host: &mut S, w| {
        l_weight(host).update_styles(|s| {
            if let Some(i) = target.inline_mut(s) {
                i.weight = w;
            }
        });
    });

    let l_italic = Rc::clone(&lens);
    let italic_row = toggle_row(
        "italic",
        tr("settings.style_italic"),
        resolved.italic,
        theme,
        move |host: &mut S| {
            l_italic(host).update_styles(|s| {
                if let Some(i) = target.inline_mut(s) {
                    i.italic = Some(!resolved.italic);
                }
            });
        },
    );

    col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(fg_row)
        .child(bg_row)
        .child(scale_row)
        .child(weight_row)
        .child(italic_row)
}

#[allow(clippy::too_many_lines)]
fn block_controls<S: 'static>(
    panel: &SettingsPanel,
    target: SyntaxStyleTarget,
    styles: &SyntaxStylesSettings,
    sheet: &DocumentStyleSheet,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let ov = target.block_ref(styles).cloned().unwrap_or_default();
    let resolved = match target {
        SyntaxStyleTarget::H1 => sheet.h1,
        SyntaxStyleTarget::H2 => sheet.h2,
        SyntaxStyleTarget::H3 => sheet.h3,
        SyntaxStyleTarget::Quote => sheet.quote,
        SyntaxStyleTarget::Callout => sheet.callout,
        SyntaxStyleTarget::CodeBlock => sheet.code_block,
        SyntaxStyleTarget::Table => sheet.table,
        SyntaxStyleTarget::Paragraph => sheet.paragraph,
        _ => sheet.math_block,
    };

    let is_heading = matches!(
        target,
        SyntaxStyleTarget::H1 | SyntaxStyleTarget::H2 | SyntaxStyleTarget::H3
    );
    let has_bg = !is_heading || ov.background.is_some();
    let has_left_bar = matches!(
        target,
        SyntaxStyleTarget::Quote
            | SyntaxStyleTarget::Callout
            | SyntaxStyleTarget::H1
            | SyntaxStyleTarget::H2
            | SyntaxStyleTarget::H3
    );
    let has_bottom_rule = is_heading;
    let has_box_padding = !is_heading;
    let has_radius = !is_heading && target != SyntaxStyleTarget::Table;

    let mut out = col().w_full().min_w(0.0).gap(10.0);

    let l_fg = Rc::clone(&lens);
    out = out.child(color_chip_row(
        panel,
        StyleColorSlot::Foreground,
        tr("settings.style_text_color"),
        ov.color.as_deref(),
        theme,
        Rc::clone(&lens),
        move |host: &mut S, val| {
            l_fg(host).update_styles(|s| {
                if let Some(b) = target.block_mut(s) {
                    b.color = val;
                }
            });
        },
    ));

    if has_bg {
        let l_bg = Rc::clone(&lens);
        out = out.child(color_chip_row(
            panel,
            StyleColorSlot::Background,
            tr("settings.style_background"),
            ov.background.as_deref(),
            theme,
            Rc::clone(&lens),
            move |host: &mut S, val| {
                l_bg(host).update_styles(|s| {
                    if let Some(b) = target.block_mut(s) {
                        b.background = val;
                    }
                });
            },
        ));
    }

    let l_acc = Rc::clone(&lens);
    out = out.child(color_chip_row(
        panel,
        StyleColorSlot::Accent,
        tr("settings.style_accent_color"),
        ov.accent_color.as_deref(),
        theme,
        Rc::clone(&lens),
        move |host: &mut S, val| {
            l_acc(host).update_styles(|s| {
                if let Some(b) = target.block_mut(s) {
                    b.accent_color = val;
                }
            });
        },
    ));

    let cur_scale = ov
        .font_scale
        .unwrap_or((resolved.font.size / sheet.paragraph.font.size.max(1.0)).clamp(0.75, 2.5));
    let l_scale = Rc::clone(&lens);
    out = out.child(stepper_row(
        "scale",
        tr("settings.style_font_scale"),
        format!("{cur_scale:.2}× ({:.0}px)", resolved.font.size),
        theme,
        move |host: &mut S, dir| {
            l_scale(host).update_styles(|s| {
                if let Some(b) = target.block_mut(s) {
                    let next = ((cur_scale + dir * 0.08) * 100.0).round() / 100.0;
                    b.font_scale = Some(next.clamp(BLOCK_FONT_SCALE_MIN, BLOCK_FONT_SCALE_MAX));
                }
            });
        },
    ));

    let l_mt = Rc::clone(&lens);
    out = out.child(stepper_row(
        "mt",
        tr("settings.style_margin_top"),
        format!("{:.0} px", resolved.margin_top),
        theme,
        move |host: &mut S, dir| {
            l_mt(host).update_styles(|s| {
                if let Some(b) = target.block_mut(s) {
                    let next = (resolved.margin_top + dir * 2.0).clamp(0.0, BLOCK_MARGIN_MAX);
                    b.margin_top = Some(next);
                }
            });
        },
    ));

    let l_mb = Rc::clone(&lens);
    out = out.child(stepper_row(
        "mb",
        tr("settings.style_margin_bottom"),
        format!("{:.0} px", resolved.margin_bottom),
        theme,
        move |host: &mut S, dir| {
            l_mb(host).update_styles(|s| {
                if let Some(b) = target.block_mut(s) {
                    let next = (resolved.margin_bottom + dir * 2.0).clamp(0.0, BLOCK_MARGIN_MAX);
                    b.margin_bottom = Some(next);
                }
            });
        },
    ));

    if has_box_padding {
        let l_px = Rc::clone(&lens);
        out = out.child(stepper_row(
            "px",
            tr("settings.style_padding_x"),
            format!("{:.0} px", resolved.padding_x),
            theme,
            move |host: &mut S, dir| {
                l_px(host).update_styles(|s| {
                    if let Some(b) = target.block_mut(s) {
                        let next = (resolved.padding_x + dir * 2.0).clamp(0.0, BLOCK_PADDING_X_MAX);
                        b.padding_x = Some(next);
                    }
                });
            },
        ));

        let l_py = Rc::clone(&lens);
        out = out.child(stepper_row(
            "py",
            tr("settings.style_padding_y"),
            format!("{:.0} px", resolved.padding_y),
            theme,
            move |host: &mut S, dir| {
                l_py(host).update_styles(|s| {
                    if let Some(b) = target.block_mut(s) {
                        let next = (resolved.padding_y + dir * 2.0).clamp(0.0, BLOCK_PADDING_Y_MAX);
                        b.padding_y = Some(next);
                    }
                });
            },
        ));
    }

    if has_left_bar {
        let l_bl = Rc::clone(&lens);
        out = out.child(stepper_row(
            "bl",
            tr("settings.style_border_left"),
            format!("{:.0} px", resolved.border_left),
            theme,
            move |host: &mut S, dir| {
                l_bl(host).update_styles(|s| {
                    if let Some(b) = target.block_mut(s) {
                        let next =
                            (resolved.border_left + dir * 1.0).clamp(0.0, BLOCK_BORDER_LEFT_MAX);
                        b.border_left = Some(next);
                    }
                });
            },
        ));
    }

    if has_bottom_rule {
        let l_bb = Rc::clone(&lens);
        out = out.child(stepper_row(
            "bb",
            tr("settings.style_border_bottom"),
            format!("{:.0} px", resolved.border_bottom),
            theme,
            move |host: &mut S, dir| {
                l_bb(host).update_styles(|s| {
                    if let Some(b) = target.block_mut(s) {
                        let next = (resolved.border_bottom + dir * 1.0)
                            .clamp(0.0, BLOCK_BORDER_BOTTOM_MAX);
                        b.border_bottom = Some(next);
                    }
                });
            },
        ));
    }

    if has_radius {
        let l_rad = Rc::clone(&lens);
        out = out.child(stepper_row(
            "radius",
            tr("settings.style_radius"),
            format!("{:.0} px", resolved.radius),
            theme,
            move |host: &mut S, dir| {
                l_rad(host).update_styles(|s| {
                    if let Some(b) = target.block_mut(s) {
                        let next = (resolved.radius + dir * 2.0).clamp(0.0, BLOCK_RADIUS_MAX);
                        b.radius = Some(next);
                    }
                });
            },
        ));
    }

    out
}

/// Clean circular color swatch row + compact `#RRGGBB` custom HEX field (eliminating
/// the dense 3-line wall of text-labeled color chips).
fn color_chip_row<S: 'static>(
    panel: &SettingsPanel,
    slot: StyleColorSlot,
    label: String,
    current: Option<&str>,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
    on_pick: impl Fn(&mut S, Option<String>) + Clone + 'static,
) -> El {
    let id = slot.slug();
    let mut swatches = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(6.0)
        .items_center();
    for (token, label_key) in COLOR_CHIPS {
        let selected = match (current, token) {
            (None, None) => true,
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        };
        let cb = on_pick.clone();
        let next_val = token.map(str::to_owned);
        let swatch = token.and_then(|t| resolve_color_spec(t, theme));
        let tip = tr(label_key);
        let dot = match swatch {
            Some(c) => row()
                .key(format!(
                    "settings-style-{id}-{}",
                    token.unwrap_or("default")
                ))
                .role("radio")
                .label(tip.clone())
                .help(tip)
                .checked(selected)
                .focusable(true)
                .size(20.0, 20.0)
                .center()
                .radius(10.0)
                .cursor(Cursor::Pointer)
                .fill(c)
                .border(
                    if selected { 2.0 } else { 1.0 },
                    if selected {
                        theme.ink
                    } else {
                        theme.rule.alpha(0.6)
                    },
                )
                .on_press_tx(move |host: &mut S, _tx| {
                    cb(host, next_val.clone());
                }),
            None => row()
                .key(format!("settings-style-{id}-default"))
                .role("radio")
                .label(tip.clone())
                .help(tip.clone())
                .checked(selected)
                .focusable(true)
                .h(20.0)
                .px(6.0)
                .center()
                .radius(10.0)
                .cursor(Cursor::Pointer)
                .fill(if selected {
                    theme.active_tab
                } else {
                    theme.paper
                })
                .border(
                    1.0,
                    if selected {
                        theme.accent.alpha(0.75)
                    } else {
                        theme.rule.alpha(0.65)
                    },
                )
                .on_press_tx(move |host: &mut S, _tx| {
                    cb(host, None);
                })
                .child(
                    text(tip)
                        .font(TextStyle::new(10.0, if selected { 560.0 } else { 440.0 }).lh(13.0))
                        .color(if selected { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
        };
        swatches = swatches.child(dot);
    }

    let hex_model = panel.style_hex_text(slot);
    let preview_swatch = resolve_color_spec(hex_model.text.trim(), theme);
    let edit_l = Rc::clone(&lens);
    let submit_l = Rc::clone(&lens);
    let apply_l = Rc::clone(&lens);
    let hex_row = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .child(
            el().size(14.0, 14.0)
                .shrink_by(0.0)
                .radius(4.0)
                .fill(preview_swatch.unwrap_or(Color::TRANSPARENT))
                .border(1.0, theme.rule.alpha(0.8)),
        )
        .child(
            text_input(hex_model, TextStyle::new(11.0, 440.0).lh(14.0).mono())
                .key(format!("settings-style-hex-{id}"))
                .role("textbox")
                .label(format!("{} ({})", tr("settings.style_custom_hex"), label))
                .placeholder(tr("settings.style_hex_placeholder"), theme.muted)
                .single_line()
                .color(theme.ink)
                .caret(theme.accent, theme.selection)
                .grow(1.0)
                .min_w(64.0)
                .max_w(132.0)
                .px(7.0)
                .py(3.0)
                .fill(theme.paper)
                .outline(1.0, 0.0, theme.rule)
                .radius(4.0)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_edit(move |host| edit_l(host).style_hex_edit(slot))
                .on_submit(move |host, _tx| {
                    submit_l(host).apply_custom_style_color(slot);
                }),
        )
        .child(
            row()
                .key(format!("settings-style-hex-{id}-apply"))
                .role("button")
                .label(tr("settings.style_hex_apply"))
                .focusable(true)
                .h(22.0)
                .px(8.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(theme.hover)
                .hover(theme.active_tab)
                .on_press_tx(move |host: &mut S, _tx| {
                    apply_l(host).apply_custom_style_color(slot);
                })
                .child(
                    text(tr("settings.style_hex_apply"))
                        .font(TextStyle::new(10.5, 500.0).lh(14.0))
                        .color(theme.ink)
                        .a11y_hidden(),
                ),
        );

    col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(4.0)
                .child(
                    text(label)
                        .font(theme.detail)
                        .color(theme.muted)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                )
                .child(
                    text(current.unwrap_or("default").to_owned())
                        .font(TextStyle::new(10.5, 440.0).lh(14.0).mono())
                        .color(theme.muted.alpha(0.75)),
                ),
        )
        .child(swatches)
        .child(hex_row)
}

fn weight_chip_row<S: 'static>(
    current: Option<u16>,
    theme: WorkbenchTheme,
    on_pick: impl Fn(&mut S, Option<u16>) + Clone + 'static,
) -> El {
    let mut chips = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(5.0)
        .items_center();
    for (w, label) in [
        (None, tr("settings.style_default")),
        (Some(400), "400".to_owned()),
        (Some(500), "500".to_owned()),
        (Some(600), "600".to_owned()),
        (Some(700), "700".to_owned()),
    ] {
        let selected = current == w;
        let cb = on_pick.clone();
        chips = chips.child(
            row()
                .key(format!(
                    "settings-style-weight-{}",
                    w.map_or_else(|| "default".to_owned(), |v| v.to_string())
                ))
                .role("radio")
                .label(label.clone())
                .checked(selected)
                .focusable(true)
                .h(22.0)
                .px(7.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(if selected {
                    theme.active_tab
                } else {
                    Color::TRANSPARENT
                })
                .border(
                    1.0,
                    if selected {
                        theme.accent.alpha(0.6)
                    } else {
                        theme.rule.alpha(0.5)
                    },
                )
                .hover(theme.hover)
                .on_press_tx(move |host: &mut S, _tx| cb(host, w))
                .child(
                    text(label)
                        .font(TextStyle::new(10.5, 460.0).lh(14.0))
                        .color(if selected { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
        );
    }

    col()
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .child(
            text(tr("settings.style_weight"))
                .font(theme.detail)
                .color(theme.muted),
        )
        .child(chips)
}

fn stepper_row<S: 'static>(
    id: &'static str,
    label: String,
    value_label: String,
    theme: WorkbenchTheme,
    on_step: impl Fn(&mut S, f32) + Clone + 'static,
) -> El {
    let dec = on_step.clone();
    let inc = on_step;
    row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(label)
                .font(theme.detail)
                .color(theme.muted)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .child(
            row()
                .shrink_by(0.0)
                .items_center()
                .gap(5.0)
                .child(
                    row()
                        .key(format!("settings-style-{id}-dec"))
                        .role("button")
                        .label("Decrease")
                        .focusable(true)
                        .size(22.0, 22.0)
                        .center()
                        .radius(4.0)
                        .cursor(Cursor::Pointer)
                        .fill(theme.hover)
                        .hover(theme.active_tab)
                        .on_press_tx(move |host: &mut S, _tx| dec(host, -1.0))
                        .child(text("−").font(theme.detail).color(theme.ink).a11y_hidden()),
                )
                .child(
                    text(value_label)
                        .font(TextStyle::new(11.0, 500.0).lh(15.0).mono())
                        .color(theme.ink),
                )
                .child(
                    row()
                        .key(format!("settings-style-{id}-inc"))
                        .role("button")
                        .label("Increase")
                        .focusable(true)
                        .size(22.0, 22.0)
                        .center()
                        .radius(4.0)
                        .cursor(Cursor::Pointer)
                        .fill(theme.hover)
                        .hover(theme.active_tab)
                        .on_press_tx(move |host: &mut S, _tx| inc(host, 1.0))
                        .child(text("+").font(theme.detail).color(theme.ink).a11y_hidden()),
                ),
        )
}

fn toggle_row<S: 'static>(
    id: &'static str,
    label: String,
    enabled: bool,
    theme: WorkbenchTheme,
    on_toggle: impl Fn(&mut S) + 'static,
) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(
            text(label.clone())
                .font(theme.detail)
                .color(theme.muted)
                .truncate()
                .min_w(0.0),
        )
        .child(
            crate::theme::pica_switch(enabled, label, false, false, theme, on_toggle)
                .key(format!("settings-style-toggle-{id}")),
        )
}

fn small_action_btn<S: 'static>(
    key: &'static str,
    label: String,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    small_action_btn_tx(key, label, theme, move |host, _tx| on_press(host))
}

fn small_action_btn_tx<S: 'static>(
    key: &'static str,
    label: String,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S, &mut rune::Tx) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .h(24.0)
        .px(8.0)
        .center()
        .radius(5.0)
        .cursor(Cursor::Pointer)
        .fill(theme.hover)
        .hover(theme.active_tab)
        .on_press_tx(move |host: &mut S, tx| on_press(host, tx))
        .child(
            text(label)
                .font(TextStyle::new(11.0, 460.0).lh(14.0))
                .color(theme.muted)
                .a11y_hidden(),
        )
}

/// Complete, multi-section interactive Markdown document showcase rendering every
/// block and inline module of Pica's typesetting engine (`H1`, `H2`, `H3`, `Paragraph`
/// with CJK `**智能体**（Agent）` / Italic / Highlight / Inline Code / Link / Strike,
/// `Callout`, `MathBlock` with `(1)` equation number, `Table`, `Quote`, and
/// line-numbered `CodeBlock`), where clicking any module selects it in the sidebar!
#[allow(clippy::too_many_lines)]
pub(crate) fn live_full_document_showcase<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    math_store: Option<&crate::rich_islands::MathStore>,
    scale: f32,
    lens: PanelLens<S>,
) -> El {
    let applied = panel.applied_settings();
    let sheet = DocumentStyleSheet::resolve(theme, &applied.typography, &applied.styles);
    let active_target = panel.selected_syntax_target();

    let inspectable = |key: &'static str, item: SyntaxStyleTarget, content: El| -> El {
        let is_sel = active_target == item;
        let l = Rc::clone(&lens);
        let mut wrap = col()
            .key(key)
            .w_full()
            .min_w(0.0)
            .radius(6.0)
            .cursor(Cursor::Pointer)
            .on_press_tx(move |host: &mut S, _tx| {
                l(host).select_syntax_target(item);
            });
        if is_sel {
            wrap = wrap.outline(1.5, 2.0, theme.accent.alpha(0.65));
        }
        wrap.child(content)
    };

    let build_heading_preview = |level: u8, title_str: &'static str, key: &'static str| -> El {
        let hb = sheet.heading(level);
        let badge_pad = ((hb.font.line_px() - 16.0) * 0.5).max(0.0);
        let (bf, bb, bi) = theme.heading_badge_colors(level, false);
        let badge_key = if key == "settings-preview-heading-level" {
            key.to_owned()
        } else {
            format!("{key}-badge")
        };
        let badge = col().pt(badge_pad).shrink_by(0.0).child(
            row()
                .key(badge_key)
                .w(24.0)
                .h(16.0)
                .center()
                .radius(4.0)
                .fill(bf)
                .border(1.0, bb)
                .child(
                    text(format!("H{level}"))
                        .font(TextStyle::new(9.5, 620.0).lh(12.0).mono())
                        .color(bi)
                        .a11y_hidden(),
                ),
        );
        let mut h_box = col()
            .w_full()
            .min_w(0.0)
            .pt(hb.margin_top.min(14.0) * 0.5)
            .pb(hb.margin_bottom.min(12.0));
        if hb.border_bottom > 0.0 || hb.border_left > 0.0 {
            h_box = h_box.border_sides(
                [0.0, 0.0, hb.border_bottom, hb.border_left],
                hb.accent_color,
            );
        }
        if hb.padding_x > 0.0 {
            h_box = h_box.px(hb.padding_x);
        }
        if let Some(bg) = hb.background {
            h_box = h_box.fill(bg).radius(hb.radius);
        }
        let cjk_styles = crate::theme::cjk_punctuation_span_styles(
            title_str,
            &[],
            applied.typography.font_family.as_deref(),
        );
        let mut t = text(title_str)
            .w_full()
            .min_w(0.0)
            .font(hb.font)
            .color(hb.color)
            .wrap_anywhere();
        if !cjk_styles.is_empty() {
            t = t.span_styles(cjk_styles);
        }
        h_box.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_start()
                .gap(8.0)
                .child(badge)
                .child(col().grow(1.0).min_w(0.0).child(t)),
        )
    };

    // 1. H1 Document Title.
    let h1_block = inspectable(
        "style-doc-h1",
        SyntaxStyleTarget::H1,
        build_heading_preview(1, "强化学习与马尔可夫决策过程", "settings-preview-h1"),
    );

    // 2. Rich Paragraph with Bold + CJK Parentheses + Italic + Highlight + InlineCode + Link + Strike.
    let p = sheet.paragraph;
    let mut para = String::new();
    para.push_str("负责学习与决策的主体称为");
    let b0 = para.len();
    para.push_str("智能体");
    let b1 = para.len();
    para.push_str("（Agent），外部一切事物合称为");
    let hl0 = para.len();
    para.push_str("交互环境");
    let hl1 = para.len();
    para.push_str("（Environment）。通过 ");
    let e0 = para.len();
    para.push_str("策略分布");
    let e1 = para.len();
    para.push('、');
    let c0 = para.len();
    para.push_str("DocumentStyleSheet");
    let c1 = para.len();
    para.push_str(" 与 ");
    let l0 = para.len();
    para.push_str("贝尔曼定理");
    let l1 = para.len();
    para.push_str(" 替换 ");
    let s0 = para.len();
    para.push_str("粗糙近似");
    let s1 = para.len();
    para.push_str("，实现零重叠排版。");

    let mut bold_sp = Span::new(b0, b1).weight(sheet.strong.weight.unwrap_or(680.0));
    if let Some(c) = sheet.strong.color {
        bold_sp = bold_sp.color(c);
    }
    if (sheet.strong.font_scale - 1.0).abs() > 0.005 {
        bold_sp = bold_sp.size(sheet.strong.resolved_size(p.font.size));
    }
    if sheet.strong.italic {
        bold_sp = bold_sp.italic();
    }
    if let Some(bg) = sheet.strong.background {
        bold_sp = bold_sp.bg(bg, sheet.strong.safe_radius(p.font.line_px()));
    }

    let mut hl_sp = Span::new(hl0, hl1);
    if let Some(c) = sheet.highlight.color {
        hl_sp = hl_sp.color(c);
    }
    if let Some(w) = sheet.highlight.weight {
        hl_sp = hl_sp.weight(w);
    }
    if let Some(bg) = sheet.highlight.background {
        hl_sp = hl_sp.bg(bg, sheet.highlight.safe_radius(p.font.line_px()));
    }

    let mut em_sp = Span::new(e0, e1);
    if sheet.emphasis.italic {
        em_sp = em_sp.italic();
    }
    if let Some(c) = sheet.emphasis.color {
        em_sp = em_sp.color(c);
    }
    if let Some(bg) = sheet.emphasis.background {
        em_sp = em_sp.bg(bg, sheet.emphasis.safe_radius(p.font.line_px()));
    }

    let mut code_sp = Span::new(c0, c1)
        .mono()
        .size(sheet.inline_code.resolved_size(p.font.size));
    if let Some(c) = sheet.inline_code.color {
        code_sp = code_sp.color(c);
    }
    if let Some(bg) = sheet.inline_code.background {
        code_sp = code_sp.bg(bg, sheet.inline_code.safe_radius(p.font.line_px()));
    }

    let lk_col = sheet.link.color.unwrap_or(theme.accent);
    let mut link_sp = Span::new(l0, l1).color(lk_col);
    if sheet.link.underline {
        link_sp = link_sp.underline(lk_col);
    }

    let sk_col = sheet.strikethrough.color.unwrap_or(theme.muted);
    let strike_sp = Span::new(s0, s1).color(sk_col);
    let spans = vec![bold_sp, hl_sp, em_sp, code_sp, link_sp, strike_sp];
    let cjk_para_styles = crate::theme::cjk_punctuation_span_styles(
        &para,
        &spans,
        applied.typography.font_family.as_deref(),
    );
    let mut para_text = text(para)
        .w_full()
        .min_w(0.0)
        .font(p.font)
        .color(p.color)
        .wrap_anywhere()
        .spans(spans)
        .strikes(vec![(s0, s1, Some(sk_col))]);
    if !cjk_para_styles.is_empty() {
        para_text = para_text.span_styles(cjk_para_styles);
    }
    let para_block = inspectable(
        "style-doc-paragraph",
        SyntaxStyleTarget::Paragraph,
        col().w_full().min_w(0.0).py(2.0).child(para_text),
    );

    // 3. H2 Heading.
    let h2_block = inspectable(
        "style-doc-h2",
        SyntaxStyleTarget::H2,
        build_heading_preview(
            2,
            "价值函数与贝尔曼期望方程",
            "settings-preview-heading-level",
        ),
    );

    // 4. Callout (`[!IMPORTANT]`).
    let cb_callout = sheet.callout;
    let (cal_accent, cal_default_bg) = theme.callout_colors(crate::theme::CalloutFamily::Info);
    let callout_block = inspectable(
        "style-doc-callout",
        SyntaxStyleTarget::Callout,
        col()
            .w_full()
            .min_w(0.0)
            .px(cb_callout.padding_x)
            .py(cb_callout.padding_y)
            .radius(cb_callout.radius)
            .fill(cb_callout.background.unwrap_or(cal_default_bg))
            .border_sides(
                [0.0, 0.0, 0.0, cb_callout.border_left.max(3.0)],
                cal_accent.alpha(0.85),
            )
            .gap(4.0)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(6.0)
                    .items_center()
                    .child(
                        text("ⓘ")
                            .font(TextStyle::new(13.0, 650.0).lh(18.0))
                            .color(cal_accent),
                    )
                    .child(
                        text("排版安全边界（Callout）")
                            .font(TextStyle::new(p.font.size, 620.0).lh(p.font.line_px()))
                            .color(cal_accent)
                            .truncate()
                            .min_w(0.0),
                    ),
            )
            .child(
                text("调整任意标题或行内字号倍率时，排版引擎会实时重算最小安全行高，确保整篇文档零重叠。")
                    .w_full()
                    .min_w(0.0)
                    .font(cb_callout.font)
                    .color(cb_callout.color)
                    .wrap_anywhere(),
            ),
    );

    // 5. Display Math Block with `(1)` Equation Numbering.
    let math_tex =
        r"v_\pi(s) = \sum_a \pi(a \mid s) \sum_{s', r} p(s', r \mid s, a)\,[r + \gamma v_\pi(s')]";
    let math_el = if let Some(store) = math_store {
        crate::rich_islands::math::block_math_element_styled_immediate(
            store,
            math_tex,
            theme,
            &sheet,
            scale,
            Some("(1)"),
            Some(520.0),
        )
    } else {
        let local_store = crate::rich_islands::MathStore::new();
        crate::rich_islands::math::block_math_element_styled_immediate(
            &local_store,
            math_tex,
            theme,
            &sheet,
            scale,
            Some("(1)"),
            Some(520.0),
        )
    };
    let math_block = inspectable(
        "style-doc-math",
        SyntaxStyleTarget::MathBlock,
        row()
            .key("math-block-studio-scroll-x")
            .w_full()
            .min_w(0.0)
            .scroll_x()
            .child(math_el),
    );

    // 6. H3 Heading.
    let h3_block = inspectable(
        "style-doc-h3",
        SyntaxStyleTarget::H3,
        build_heading_preview(3, "核心模块排版参数与状态对比", "settings-preview-h3"),
    );

    // 7. 2D GFM Table.
    let tb = sheet.table;
    let th_bg = tb
        .background
        .unwrap_or_else(|| theme.sunken.alpha(if theme.dark { 0.65 } else { 0.72 }));
    let build_tcell = |txt: &'static str, is_hdr: bool| -> El {
        col()
            .grow(1.0)
            .min_w(0.0)
            .px(tb.padding_x.clamp(8.0, 18.0))
            .py(tb.padding_y.clamp(5.0, 14.0))
            .child(
                text(txt)
                    .font(if is_hdr {
                        sheet.table_header_font
                    } else {
                        sheet.table_body_font
                    })
                    .color(tb.color)
                    .truncate()
                    .min_w(0.0),
            )
    };
    let table_card = col()
        .w_full()
        .min_w(0.0)
        .radius(tb.radius.max(6.0))
        .clip_rounded(tb.radius.max(6.0))
        .border(1.0, tb.accent_color)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .fill(th_bg)
                .border_sides([0.0, 0.0, 1.0, 0.0], tb.accent_color)
                .child(build_tcell("语法模块", true))
                .child(build_tcell("默认策略", true))
                .child(build_tcell("导出表现", true)),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .fill(theme.paper)
                .border_sides([0.0, 0.0, 1.0, 0.0], tb.accent_color.alpha(0.5))
                .child(build_tcell("行内公式 $v_π$", false))
                .child(build_tcell("原位极速悬浮", false))
                .child(build_tcell("矢量 MathML/PDF", false)),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .fill(theme.paper)
                .child(build_tcell("图片 ![|50%]", false))
                .child(build_tcell("手柄无极缩放", false))
                .child(build_tcell("同步 Pandoc 宽度", false)),
        );
    let table_block = inspectable("style-doc-table", SyntaxStyleTarget::Table, table_card);

    // 8. Blockquote.
    let q = sheet.quote;
    let mut quote_card = col()
        .w_full()
        .min_w(0.0)
        .pl(q.padding_x)
        .pr(q.padding_x.min(16.0))
        .py(q.padding_y)
        .radius(q.radius)
        .fill(
            q.background
                .unwrap_or_else(|| theme.sunken.alpha(if theme.dark { 0.30 } else { 0.38 })),
        );
    if q.border_left > 0.0 {
        quote_card = quote_card.border_sides([0.0, 0.0, 0.0, q.border_left], q.accent_color);
    }
    quote_card = quote_card.child(
        text("引用块：用克制的灰阶深浅区分信息层级，点击整篇文档中的任意模块即可在左侧逐项微调。")
            .w_full()
            .min_w(0.0)
            .font(q.font)
            .color(q.color)
            .wrap_anywhere(),
    );
    let quote_block = inspectable("style-doc-quote", SyntaxStyleTarget::Quote, quote_card);

    // 9. Fenced Code Block with Line-Number Gutter.
    let cb = sheet.code_block;
    let code_card = col()
        .w_full()
        .min_w(0.0)
        .radius(cb.radius)
        .clip_rounded(cb.radius)
        .fill(cb.background.unwrap_or(theme.sunken))
        .border(1.0, cb.accent_color)
        .child(
            row()
                .w_full()
                .px(cb.padding_x)
                .py(4.0)
                .justify_between()
                .items_center()
                .fill(theme.ink.alpha(0.02))
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.4))
                .child(
                    text("rust")
                        .font(TextStyle::new(10.5, 520.0).lh(14.0).mono())
                        .color(theme.muted),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .child(
                    col()
                        .w(32.0)
                        .shrink_by(0.0)
                        .py(cb.padding_y)
                        .pr(8.0)
                        .items_end()
                        .fill(theme.ink.alpha(0.015))
                        .border_sides([0.0, 1.0, 0.0, 0.0], theme.rule.alpha(0.35))
                        .child(
                            text("1\n2\n3")
                                .font(cb.font)
                                .color(theme.muted.alpha(0.60))
                                .a11y_hidden(),
                        ),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .px(cb.padding_x)
                        .py(cb.padding_y)
                        .child(
                            text("fn safe_line_px(size: f32, ratio: f32) -> f32 {\n    (size * ratio).max(size + 5.0).round()\n}")
                                .w_full()
                                .min_w(0.0)
                                .font(cb.font)
                                .color(cb.color)
                                .wrap_anywhere(),
                        ),
                ),
        );
    let code_block = inspectable("style-doc-code", SyntaxStyleTarget::CodeBlock, code_card);

    // Proportional preview page margin reflecting `applied.typography.page_margin`.
    let preview_pad_x = (applied.typography.page_margin * 0.55).clamp(14.0, 56.0);
    let block_gap = applied.typography.paragraph_spacing.clamp(6.0, 24.0);

    col()
        .key("settings-syntax-live-preview")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(tr("settings.style_studio_full_doc_title"))
                        .font(TextStyle::new(11.5, 540.0).lh(15.0))
                        .color(theme.muted)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                )
                .child(
                    text(format!(
                        "{} · {:.0}px / {:.0}px",
                        active_target.label(),
                        applied.typography.page_margin,
                        applied.typography.max_line_width
                    ))
                    .font(TextStyle::new(10.5, 480.0).lh(14.0).mono())
                    .color(theme.accent)
                    .truncate()
                    .min_w(0.0),
                ),
        )
        .child(
            col()
                .key("style-studio-full-document")
                .w_full()
                .min_w(0.0)
                .px(preview_pad_x)
                .py(22.0)
                .gap(block_gap)
                .radius(10.0)
                .fill(theme.paper)
                .border(1.0, theme.rule.alpha(0.72))
                .child(h1_block)
                .child(para_block)
                .child(h2_block)
                .child(callout_block)
                .child(math_block)
                .child(h3_block)
                .child(table_block)
                .child(quote_block)
                .child(code_block),
        )
}
