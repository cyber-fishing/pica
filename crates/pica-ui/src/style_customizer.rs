//! Appearance Accent Palette picker, Font Families controls, shared built-in
//! syntax target metadata, and the Settings → Typography jump card to the
//! independent Syntax Studio.

use std::rc::Rc;

use pica_settings::{
    AccentPalette, BlockStyleOverride, InlineStyleOverride, StylePresetId, SyntaxStylesSettings,
};
use rune::{Color, Cursor, El, TextStyle, col, el, row, text, text_input};

use crate::i18n::tr;
use crate::settings::{PanelLens, SettingsPanel};
use crate::syntax_studio::StudioLaunchTarget;
use crate::theme::{WorkbenchTheme, accent_color, focus_color};
use crate::ui_kit::{Tone, action_chip, card};

/// Which color property slot on a syntax target a custom HEX input edits.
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

/// Which built-in Markdown syntax element is selected in Syntax Studio.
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

/// Semantic color token swatches shared by Syntax Studio color editors.
pub(crate) const COLOR_CHIPS: [(Option<&str>, &str); 9] = [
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

/// Localized label for a built-in [`StylePresetId`].
pub(crate) fn preset_label(preset: StylePresetId) -> String {
    tr(match preset {
        StylePresetId::Default => "settings.style_preset_default",
        StylePresetId::Technical => "settings.style_preset_technical",
        StylePresetId::Academic => "settings.style_preset_academic",
        StylePresetId::WarmReading => "settings.style_preset_warm_reading",
        StylePresetId::FocusContrast => "settings.style_preset_focus_contrast",
    })
}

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
                .on_press(move |host: &mut S, _tx: &mut rune::Tx| {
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

/// Concise Settings → Typography launch card that opens the independent
/// Syntax Studio for per-syntax Markdown styling while keeping ordinary global
/// typography in Settings.
pub(crate) fn syntax_studio_typography_link_card<S: 'static>(
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    card(theme)
        .key("settings-typography-syntax-studio-card")
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(200.0)
                        .gap(3.0)
                        .child(
                            text(tr("settings.syntax_styles_title"))
                                .font(theme.label_sm)
                                .color(theme.ink)
                                .w_full()
                                .min_w(0.0)
                                .wrap_anywhere(),
                        )
                        .child(
                            text(tr("settings.syntax_styles_description"))
                                .font(theme.detail)
                                .color(theme.muted)
                                .w_full()
                                .min_w(0.0)
                                .wrap_anywhere(),
                        ),
                )
                .child(action_chip(
                    "settings-open-syntax-studio-from-typography",
                    tr("syntax_studio.open_studio"),
                    Tone::Primary,
                    false,
                    false,
                    theme,
                    move |host: &mut S| {
                        lens(host).request_open_syntax_studio(StudioLaunchTarget::BuiltinStyles);
                    },
                )),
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
        .on_press(move |host: &mut S, _tx: &mut rune::Tx| on_press(host))
        .child(
            text(label)
                .font(TextStyle::new(11.0, if selected { 520.0 } else { 440.0 }).lh(14.0))
                .color(if selected { theme.ink } else { theme.muted })
                .a11y_hidden(),
        )
}
