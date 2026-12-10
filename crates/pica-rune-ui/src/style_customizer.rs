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
    CodeBlock,
    Table,
    MathBlock,
}

impl SyntaxStyleTarget {
    pub(crate) const ALL: [Self; 13] = [
        Self::Strong,
        Self::Emphasis,
        Self::InlineCode,
        Self::Link,
        Self::Strikethrough,
        Self::Highlight,
        Self::H1,
        Self::H2,
        Self::H3,
        Self::Quote,
        Self::CodeBlock,
        Self::Table,
        Self::MathBlock,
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
            Self::CodeBlock => "code-block",
            Self::Table => "table",
            Self::MathBlock => "math-block",
        }
    }

    pub(crate) fn label(self) -> String {
        tr(match self {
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
            Self::H1 => Some(&mut s.h1),
            Self::H2 => Some(&mut s.h2),
            Self::H3 => Some(&mut s.h3),
            Self::Quote => Some(&mut s.quote),
            Self::CodeBlock => Some(&mut s.code_block),
            Self::Table => Some(&mut s.table),
            Self::MathBlock => Some(&mut s.math_block),
            _ => None,
        }
    }

    pub(crate) fn block_ref(self, s: &SyntaxStylesSettings) -> Option<&BlockStyleOverride> {
        match self {
            Self::H1 => Some(&s.h1),
            Self::H2 => Some(&s.h2),
            Self::H3 => Some(&s.h3),
            Self::Quote => Some(&s.quote),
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
                .wrap(),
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
                        .wrap(),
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

/// Builds the interactive Syntax Block & Inline Style Customizer + Live Preview Card
/// mounted inside Settings → Typography.
pub(crate) fn syntax_styles_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let target = panel.selected_syntax_target();
    let applied = panel.applied_settings();
    let styles = &panel.draft().styles;
    let sheet = DocumentStyleSheet::resolve(theme, &applied.typography, &applied.styles);

    // 0. Curated non-green one-click Style Presets bar.
    let mut presets_row = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(6.0)
        .items_center();
    for preset in StylePresetId::ALL {
        let active = preset.matches_settings(panel.draft());
        let swatch = accent_color(preset.accent(), theme.dark);
        let label = preset_label(preset);
        let l = Rc::clone(&lens);
        presets_row = presets_row.child(
            row()
                .key(format!("settings-style-preset-{}", preset.slug()))
                .role("button")
                .label(label.clone())
                .focusable(true)
                .h(26.0)
                .px(9.0)
                .gap(6.0)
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
                        swatch.alpha(0.7)
                    } else {
                        theme.rule.alpha(0.6)
                    },
                )
                .hover(theme.hover)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_press_tx(move |host: &mut S, _tx| {
                    l(host).apply_style_preset(preset);
                })
                .child(el().size(8.0, 8.0).radius(4.0).fill(swatch))
                .child(
                    text(label)
                        .font(TextStyle::new(11.5, if active { 540.0 } else { 440.0 }).lh(15.0))
                        .color(if active { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
        );
    }

    // 1. Target selector pills.
    let mut tabs = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(6.0)
        .items_center();
    for item in SyntaxStyleTarget::ALL {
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
            .h(26.0)
            .px(9.0)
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
                    theme.accent.alpha(0.55)
                } else {
                    theme.rule.alpha(0.6)
                },
            )
            .hover(theme.hover)
            .focus_ring(1.5, 1.0, focus_color(theme))
            .on_press_tx(move |host: &mut S, _tx| {
                l(host).select_syntax_target(item);
            })
            .child(
                text(item.label())
                    .font(TextStyle::new(11.5, if active { 540.0 } else { 440.0 }).lh(15.0))
                    .color(if active { theme.ink } else { theme.muted })
                    .a11y_hidden(),
            );
        if modified {
            pill = pill.child(el().size(5.0, 5.0).radius(3.0).fill(theme.accent));
        }
        tabs = tabs.child(pill);
    }

    // 2. Property controls for selected target (including custom #RRGGBB HEX inputs).
    let editor_controls = if target.is_inline() {
        inline_controls(panel, target, styles, &sheet, theme, Rc::clone(&lens))
    } else {
        block_controls(panel, target, styles, &sheet, theme, Rc::clone(&lens))
    };

    // 3. Export / Import TOML & Reset actions.
    let l_copy_toml = Rc::clone(&lens);
    let l_toggle_toml = Rc::clone(&lens);
    let l_reset_one = Rc::clone(&lens);
    let l_reset_all = Rc::clone(&lens);
    let actions = row()
        .w_full()
        .flex_wrap()
        .justify_end()
        .gap(8.0)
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
            "settings-style-reset-one",
            tr("settings.style_reset_one"),
            theme,
            move |host: &mut S| {
                l_reset_one(host).reset_selected_syntax_style();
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

    let mut controls_card = col()
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .radius(8.0)
        .fill(theme.canvas.alpha(if theme.dark { 0.65 } else { 0.7 }))
        .child(editor_controls);

    if let Some(hex_err) = panel.style_hex_error() {
        controls_card = controls_card.child(
            text(hex_err.to_owned())
                .key("settings-style-hex-error")
                .role("alert")
                .font(theme.detail)
                .color(theme.error)
                .wrap(),
        );
    }
    controls_card = controls_card.child(actions);

    if panel.is_style_toml_open() {
        let toml_edit_l = Rc::clone(&lens);
        let toml_apply_l = Rc::clone(&lens);
        let mut drawer = col()
            .key("settings-style-toml-drawer")
            .w_full()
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
                .h(96.0)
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
                    .wrap(),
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
        controls_card = controls_card.child(drawer);
    }

    // 4. Live multi-element typography preview card rendered through DocumentStyleSheet.
    let preview = live_syntax_preview_card(theme, &sheet);

    col()
        .key("settings-syntax-styles")
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .pt(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.6))
        .child(
            col()
                .w_full()
                .gap(3.0)
                .child(
                    text(tr("settings.syntax_styles_title"))
                        .font(TextStyle::new(13.0, 580.0).lh(18.0))
                        .color(theme.ink),
                )
                .child(
                    text(tr("settings.syntax_styles_description"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap(),
                ),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    text(tr("settings.style_presets_title"))
                        .font(theme.detail)
                        .color(theme.muted),
                )
                .child(presets_row),
        )
        .child(tabs)
        .child(controls_card)
        .child(preview)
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
        .gap(8.0)
        .child(fg_row)
        .child(bg_row)
        .child(scale_row)
        .child(weight_row)
        .child(italic_row)
}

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
        SyntaxStyleTarget::CodeBlock => sheet.code_block,
        SyntaxStyleTarget::Table => sheet.table,
        _ => sheet.math_block,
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
                if let Some(b) = target.block_mut(s) {
                    b.color = val;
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
                if let Some(b) = target.block_mut(s) {
                    b.background = val;
                }
            });
        },
    );

    let l_acc = Rc::clone(&lens);
    let acc_row = color_chip_row(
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
    );

    let cur_scale = ov
        .font_scale
        .unwrap_or((resolved.font.size / sheet.paragraph.font.size.max(1.0)).clamp(0.75, 2.5));
    let l_scale = Rc::clone(&lens);
    let scale_row = stepper_row(
        "scale",
        tr("settings.style_font_scale"),
        format!(
            "{cur_scale:.2}×  ({:.1}px / lh {:.0}px)",
            resolved.font.size,
            resolved.font.line_px()
        ),
        theme,
        move |host: &mut S, dir| {
            l_scale(host).update_styles(|s| {
                if let Some(b) = target.block_mut(s) {
                    let next = ((cur_scale + dir * 0.08) * 100.0).round() / 100.0;
                    b.font_scale = Some(next.clamp(BLOCK_FONT_SCALE_MIN, BLOCK_FONT_SCALE_MAX));
                }
            });
        },
    );

    let l_mt = Rc::clone(&lens);
    let mt_row = stepper_row(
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
    );

    let l_mb = Rc::clone(&lens);
    let mb_row = stepper_row(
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
    );

    let l_px = Rc::clone(&lens);
    let px_row = stepper_row(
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
    );

    let l_py = Rc::clone(&lens);
    let py_row = stepper_row(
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
    );

    let l_bl = Rc::clone(&lens);
    let bl_row = stepper_row(
        "bl",
        tr("settings.style_border_left"),
        format!("{:.0} px", resolved.border_left),
        theme,
        move |host: &mut S, dir| {
            l_bl(host).update_styles(|s| {
                if let Some(b) = target.block_mut(s) {
                    let next = (resolved.border_left + dir * 1.0).clamp(0.0, BLOCK_BORDER_LEFT_MAX);
                    b.border_left = Some(next);
                }
            });
        },
    );

    let l_bb = Rc::clone(&lens);
    let bb_row = stepper_row(
        "bb",
        tr("settings.style_border_bottom"),
        format!("{:.0} px", resolved.border_bottom),
        theme,
        move |host: &mut S, dir| {
            l_bb(host).update_styles(|s| {
                if let Some(b) = target.block_mut(s) {
                    let next =
                        (resolved.border_bottom + dir * 1.0).clamp(0.0, BLOCK_BORDER_BOTTOM_MAX);
                    b.border_bottom = Some(next);
                }
            });
        },
    );

    let l_rad = Rc::clone(&lens);
    let rad_row = stepper_row(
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
    );

    col()
        .w_full()
        .gap(8.0)
        .child(fg_row)
        .child(bg_row)
        .child(acc_row)
        .child(scale_row)
        .child(mt_row)
        .child(mb_row)
        .child(px_row)
        .child(py_row)
        .child(bl_row)
        .child(bb_row)
        .child(rad_row)
}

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
    let mut chips = row().w_full().flex_wrap().gap(5.0).items_center();
    for (token, label_key) in COLOR_CHIPS {
        let selected = match (current, token) {
            (None, None) => true,
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        };
        let cb = on_pick.clone();
        let next_val = token.map(str::to_owned);
        let swatch = token.and_then(|t| resolve_color_spec(t, theme));
        let mut chip = row()
            .key(format!(
                "settings-style-{id}-{}",
                token.unwrap_or("default")
            ))
            .role("radio")
            .label(tr(label_key))
            .checked(selected)
            .focusable(true)
            .h(22.0)
            .px(7.0)
            .gap(4.0)
            .items_center()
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
                    swatch.unwrap_or(theme.accent).alpha(0.7)
                } else {
                    theme.rule.alpha(0.5)
                },
            )
            .hover(theme.hover)
            .on_press_tx(move |host: &mut S, _tx| {
                cb(host, next_val.clone());
            });
        if let Some(c) = swatch {
            chip = chip.child(el().size(8.0, 8.0).radius(4.0).fill(c));
        }
        chip = chip.child(
            text(tr(label_key))
                .font(TextStyle::new(11.0, 440.0).lh(14.0))
                .color(if selected { theme.ink } else { theme.muted })
                .a11y_hidden(),
        );
        chips = chips.child(chip);
    }

    let hex_model = panel.style_hex_text(slot);
    let preview_swatch = resolve_color_spec(hex_model.text.trim(), theme);
    let edit_l = Rc::clone(&lens);
    let submit_l = Rc::clone(&lens);
    let apply_l = Rc::clone(&lens);
    let hex_row = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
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
            text_input(hex_model, TextStyle::new(11.5, 440.0).lh(15.0).mono())
                .key(format!("settings-style-hex-{id}"))
                .role("textbox")
                .label(format!("{} ({})", tr("settings.style_custom_hex"), label))
                .placeholder(tr("settings.style_hex_placeholder"), theme.muted)
                .single_line()
                .color(theme.ink)
                .caret(theme.accent, theme.selection)
                .grow(1.0)
                .min_w(72.0)
                .max_w(150.0)
                .px(8.0)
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
                        .font(TextStyle::new(11.0, 480.0).lh(14.0))
                        .color(theme.ink)
                        .a11y_hidden(),
                ),
        );

    row()
        .w_full()
        .items_start()
        .justify_between()
        .gap(12.0)
        .child(
            text(label)
                .font(theme.detail)
                .color(theme.muted)
                .w(88.0)
                .pt(3.0)
                .shrink_by(0.0),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .child(chips)
                .child(hex_row),
        )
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
                        theme.rule.alpha(0.5)
                    },
                )
                .hover(theme.hover)
                .on_press_tx(move |host: &mut S, _tx| cb(host, w))
                .child(
                    text(label)
                        .font(TextStyle::new(11.0, 460.0).lh(14.0))
                        .color(if selected { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
        );
    }

    row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(
            text(tr("settings.style_weight"))
                .font(theme.detail)
                .color(theme.muted)
                .w(88.0)
                .shrink_by(0.0),
        )
        .child(chips.grow(1.0).min_w(0.0))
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
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(text(label).font(theme.detail).color(theme.muted))
        .child(
            row()
                .items_center()
                .gap(6.0)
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
                        .font(TextStyle::new(11.5, 480.0).lh(15.0))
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
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(text(label.clone()).font(theme.detail).color(theme.muted))
        .child(
            row()
                .key(format!("settings-style-toggle-{id}"))
                .role("switch")
                .label(label)
                .checked(enabled)
                .focusable(true)
                .h(22.0)
                .px(10.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(if enabled {
                    theme.accent.alpha(0.22)
                } else {
                    theme.hover
                })
                .border(
                    1.0,
                    if enabled {
                        theme.accent.alpha(0.6)
                    } else {
                        theme.rule.alpha(0.5)
                    },
                )
                .on_press_tx(move |host: &mut S, _tx| on_toggle(host))
                .child(
                    text(if enabled { "On" } else { "Off" })
                        .font(TextStyle::new(11.0, 500.0).lh(14.0))
                        .color(if enabled { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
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
        .px(9.0)
        .center()
        .radius(5.0)
        .cursor(Cursor::Pointer)
        .fill(theme.hover)
        .hover(theme.active_tab)
        .on_press_tx(move |host: &mut S, tx| on_press(host, tx))
        .child(
            text(label)
                .font(TextStyle::new(11.5, 460.0).lh(15.0))
                .color(theme.muted)
                .a11y_hidden(),
        )
}

/// Live mini-document card rendering Heading, Paragraph (with Bold, Italic, Code, Link),
/// Blockquote, and Code Block strictly using the resolved `DocumentStyleSheet`.
fn live_syntax_preview_card(theme: WorkbenchTheme, sheet: &DocumentStyleSheet) -> El {
    let h2 = sheet.h2;
    let p = sheet.paragraph;
    let q = sheet.quote;
    let cb = sheet.code_block;

    // Sample paragraph with Bold + Highlight + Italic + Inline Code + Link.
    let prefix = "排版引擎自动校准行高：";
    let bold_txt = "重点加粗词";
    let mid0 = "、";
    let hl_txt = "高亮标注";
    let mid1 = "、";
    let em_txt = "斜体强调";
    let mid2 = "、";
    let code_txt = "DocumentStyleSheet";
    let mid3 = " 与 ";
    let link_txt = "超链接";
    let suffix = "，绝不重叠。";
    let mut para = String::new();
    para.push_str(prefix);
    let b0 = para.len();
    para.push_str(bold_txt);
    let b1 = para.len();
    para.push_str(mid0);
    let hl0 = para.len();
    para.push_str(hl_txt);
    let hl1 = para.len();
    para.push_str(mid1);
    let e0 = para.len();
    para.push_str(em_txt);
    let e1 = para.len();
    para.push_str(mid2);
    let c0 = para.len();
    para.push_str(code_txt);
    let c1 = para.len();
    para.push_str(mid3);
    let l0 = para.len();
    para.push_str(link_txt);
    let l1 = para.len();
    para.push_str(suffix);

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

    let mut em_sp = Span::new(e0, e1);
    if sheet.emphasis.italic {
        em_sp = em_sp.italic();
    }
    if let Some(c) = sheet.emphasis.color {
        em_sp = em_sp.color(c);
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

    let mut h2_el = col().w_full().min_w(0.0).pb(h2.margin_bottom.min(10.0));
    if h2.border_bottom > 0.0 || h2.border_left > 0.0 {
        h2_el = h2_el.border_sides(
            [0.0, 0.0, h2.border_bottom, h2.border_left],
            h2.accent_color,
        );
    }
    if h2.padding_x > 0.0 {
        h2_el = h2_el.px(h2.padding_x);
    }
    if let Some(bg) = h2.background {
        h2_el = h2_el.fill(bg).radius(h2.radius);
    }
    let h2_badge_pad = ((h2.font.line_px() - 16.0) * 0.5).max(0.0);
    let h2_badge = col().pt(h2_badge_pad).shrink_by(0.0).child(
        row()
            .key("settings-preview-heading-level")
            .w(24.0)
            .h(16.0)
            .center()
            .radius(4.0)
            .fill(theme.accent.alpha(if theme.dark { 0.14 } else { 0.10 }))
            .border(
                1.0,
                theme.accent.alpha(if theme.dark { 0.30 } else { 0.24 }),
            )
            .child(
                text("H2")
                    .font(TextStyle::new(9.5, 620.0).lh(12.0).mono())
                    .color(theme.accent.alpha(if theme.dark { 0.85 } else { 0.80 }))
                    .a11y_hidden(),
            ),
    );
    h2_el = h2_el.child(
        row()
            .w_full()
            .min_w(0.0)
            .items_start()
            .gap(8.0)
            .child(h2_badge)
            .child(
                col().grow(1.0).min_w(0.0).child(
                    text("二级标题样式预览")
                        .w_full()
                        .min_w(0.0)
                        .font(h2.font)
                        .color(h2.color)
                        .wrap(),
                ),
            ),
    );

    let mut quote_el = col()
        .w_full()
        .min_w(0.0)
        .pl(q.padding_x)
        .pr(q.padding_x.min(14.0))
        .py(q.padding_y)
        .radius(q.radius)
        .fill(
            q.background
                .unwrap_or_else(|| theme.sunken.alpha(if theme.dark { 0.30 } else { 0.38 })),
        );
    if q.border_left > 0.0 {
        quote_el = quote_el.border_sides([0.0, 0.0, 0.0, q.border_left], q.accent_color);
    }
    quote_el = quote_el.child(
        text("引用块：每个语法块独立定义颜色、间距与边框，排版引擎实时保障零重叠。")
            .w_full()
            .min_w(0.0)
            .font(q.font)
            .color(q.color)
            .wrap(),
    );

    let code_el = col()
        .w_full()
        .min_w(0.0)
        .px(cb.padding_x)
        .py(cb.padding_y)
        .radius(cb.radius)
        .fill(cb.background.unwrap_or(theme.sunken))
        .border(1.0, cb.accent_color)
        .child(
            text("let lh = (size * ratio).max(size + headroom);")
                .w_full()
                .min_w(0.0)
                .font(cb.font)
                .color(cb.color)
                .wrap(),
        );

    col()
        .key("settings-syntax-live-preview")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(14.0)
        .radius(8.0)
        .fill(theme.paper)
        .border(1.0, theme.rule.alpha(0.75))
        .child(h2_el)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .pb(p.margin_bottom.min(14.0))
                .child(
                    text(para)
                        .w_full()
                        .min_w(0.0)
                        .font(p.font)
                        .color(p.color)
                        .wrap()
                        .spans(vec![bold_sp, hl_sp, em_sp, code_sp, link_sp]),
                ),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .pb(q.margin_bottom.min(14.0))
                .child(quote_el),
        )
        .child(code_el)
}
