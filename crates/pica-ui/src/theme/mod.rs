//! The two-layer theme: a raw [`Palette`] and semantic [`Theme`] tokens.
//!
//! No colour or size literal exists outside this module; the canvas reads only
//! tokens. All lengths are logical pixels. The derivation runs one way:
//! `Palette → Theme → ShellTheme`, and the component layer's theme is in turn
//! derived from the installed [`Theme`] (see [`crate::components`]); nothing
//! ever writes back.

#[cfg(test)]
mod contrast;
mod palette;
mod shell;
mod syntax;

use crate::highlight::CodeScope;
use gpui::{App, FontFallbacks, FontWeight, Global, Hsla, SharedString};
use pica_editor::TokenClass;

pub use palette::Palette;

/// GPUI's name for the platform's interface font.
const SYSTEM_UI_FONT: &str = ".SystemUIFont";

/// Explicit Latin, CJK and emoji fallbacks for native interface fonts.
#[cfg(target_os = "macos")]
const UI_FONT_FALLBACKS: &[&str] = &[
    "Helvetica Neue",
    "PingFang SC",
    "Hiragino Sans GB",
    "Apple Color Emoji",
];
/// Explicit Latin, CJK and emoji fallbacks for native interface fonts.
#[cfg(target_os = "windows")]
const UI_FONT_FALLBACKS: &[&str] = &[
    "Segoe UI",
    "Microsoft YaHei UI",
    "Microsoft JhengHei UI",
    "Segoe UI Emoji",
];
/// Explicit Latin, CJK and emoji fallbacks for native interface fonts.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const UI_FONT_FALLBACKS: &[&str] = &[
    "Noto Sans",
    "DejaVu Sans",
    "Noto Sans CJK SC",
    "Noto Color Emoji",
];

/// The monospace family each platform ships.
#[cfg(target_os = "macos")]
pub const DEFAULT_MONO_FONT: &str = "Menlo";
/// The monospace family each platform ships.
#[cfg(target_os = "windows")]
pub const DEFAULT_MONO_FONT: &str = "Consolas";
/// The monospace family each platform ships.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const DEFAULT_MONO_FONT: &str = "DejaVu Sans Mono";

#[cfg(target_os = "macos")]
const MONO_FONT_FALLBACKS: &[&str] = &["SF Mono", "Monaco", "PingFang SC", "Apple Color Emoji"];
#[cfg(target_os = "windows")]
const MONO_FONT_FALLBACKS: &[&str] = &[
    "Cascadia Mono",
    "Courier New",
    "Microsoft YaHei UI",
    "Segoe UI Emoji",
];
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const MONO_FONT_FALLBACKS: &[&str] = &[
    "Noto Sans Mono",
    "Liberation Mono",
    "Noto Sans Mono CJK SC",
    "Noto Color Emoji",
];

fn fallback_chain(families: &[&str]) -> FontFallbacks {
    FontFallbacks::from_fonts(families.iter().map(|family| (*family).to_owned()).collect())
}

pub use shell::ShellTheme;
pub use syntax::SyntaxTheme;

/// Semantic style tokens, installed as a gpui [`Global`].
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    /// Changes whenever the theme does; layout caches key on it.
    pub epoch: u64,
    /// The editor background.
    pub editor_background: Hsla,
    /// Body text.
    pub text: Hsla,
    /// Revealed Markdown syntax and other de-emphasised text.
    pub text_muted: Hsla,
    /// Links.
    pub link: Hsla,
    /// Source-mode Markdown tokens and code scopes.
    pub syntax: SyntaxTheme,
    /// Code, math and HTML block backgrounds, and inline code.
    pub code_background: Hsla,
    /// Table background.
    pub table_background: Hsla,
    /// The bar of a block quote.
    pub quote_bar: Hsla,
    /// Selection rectangles.
    pub selection: Hsla,
    /// The caret.
    pub caret: Hsla,
    /// Bullets, numbers and checkbox outlines.
    pub marker: Hsla,
    /// Thematic breaks.
    pub rule: Hsla,
    /// Checked task boxes.
    pub checkbox_fill: Hsla,
    /// Informational callout accent.
    pub callout_info: Hsla,
    /// Tip and success callout accent.
    pub callout_tip: Hsla,
    /// Warning callout accent.
    pub callout_warning: Hsla,
    /// Danger callout accent.
    pub callout_danger: Hsla,
    /// Font size multipliers of heading levels 1 to 6.
    pub heading_scale: [f32; 6],
    /// Leading for Live headings, relative to the heading font size.
    pub heading_line_height_ratio: f32,
    /// Section separation above a Live heading in logical pixels.
    pub heading_space_before: f32,
    /// Space between a Live heading and its section in logical pixels.
    pub heading_space_after: f32,
    /// The body font family.
    pub body_font: SharedString,
    /// Explicit CJK, complex-script and emoji fallbacks for body text.
    pub body_font_fallbacks: FontFallbacks,
    /// The font family of chrome: sidebar, tabs, dialogs, menus.
    pub ui_font: SharedString,
    /// Explicit CJK, complex-script and emoji fallbacks for chrome text.
    pub ui_font_fallbacks: FontFallbacks,
    /// The monospace font family, with a per-platform default.
    pub mono_font: SharedString,
    /// Explicit monospace, CJK and emoji fallbacks for code and Markdown syntax.
    pub mono_font_fallbacks: FontFallbacks,
    /// The base font size.
    pub base_font_size: f32,
    /// Line height as a multiple of the font size.
    pub line_height_ratio: f32,
    /// Extra advance between grapheme clusters, in logical pixels.
    pub letter_spacing: f32,
    /// Height of an empty line in Live mode as a multiple of a line.
    pub blank_line_ratio: f32,
    /// Vertical space below every top-level block.
    pub block_spacing: f32,
    /// Vertical space between the leaves of one block.
    pub leaf_spacing: f32,
    /// Horizontal indent of one container level.
    pub container_indent: f32,
    /// Padding inside code-like surfaces.
    pub surface_padding: f32,
    /// Corner radius of surfaces.
    pub corner_radius: f32,
    /// Width of quote and callout bars.
    pub bar_width: f32,
    /// Side margin of the text column.
    pub page_margin: f32,
    /// Widest the text column grows.
    pub column_max_width: f32,
    /// Vertical margin above the first and below the last block.
    pub page_padding_y: f32,
    /// Caret width.
    pub caret_width: f32,
    /// Caret blink period (half cycle) in milliseconds.
    pub caret_blink_ms: u64,
    /// Tokens of the workbench chrome around the editor.
    pub shell: ShellTheme,
    /// The outline of a formula that failed to typeset.
    pub math_error: Hsla,
    /// The size of a block formula relative to the base font size.
    pub math_block_scale: f32,
    /// Vertical padding above and below a typeset block formula.
    pub math_block_padding: f32,
    /// Horizontal padding on each side of an inline formula, in logical pixels.
    pub math_inline_padding_x: f32,
    /// The border and the row and column rules of a rendered table.
    pub table_rule: Hsla,
    /// Thickness of the table border and rules.
    pub table_rule_width: f32,
    /// The background of the header row of a rendered table.
    pub table_header_background: Hsla,
    /// The background of every other body row of a rendered table.
    pub table_zebra: Hsla,
    /// The weight of header cell text.
    pub table_header_weight: FontWeight,
    /// Horizontal padding inside a table cell.
    pub table_cell_padding_x: f32,
    /// Vertical padding inside a table cell.
    pub table_cell_padding_y: f32,
    /// The narrowest a table column's text is wrapped to.
    pub table_min_column_width: f32,
}

impl Theme {
    fn from_palette(palette: &Palette) -> Self {
        Self {
            epoch: 0,
            editor_background: palette.paper,
            text: palette.ink,
            text_muted: palette.readable_muted,
            link: palette.accent,
            syntax: SyntaxTheme::from_palette(palette),
            code_background: palette.paper_sunken,
            table_background: palette.paper_sunken,
            quote_bar: palette.decorative_faint,
            selection: palette.accent_wash,
            caret: palette.accent,
            marker: palette.readable_muted,
            rule: palette.decorative_faint,
            checkbox_fill: palette.accent,
            callout_info: palette.blue,
            callout_tip: palette.green,
            callout_warning: palette.amber,
            callout_danger: palette.red,
            heading_scale: [2.0, 1.6, 1.35, 1.2, 1.1, 1.0],
            heading_line_height_ratio: 1.38,
            heading_space_before: 22.0,
            heading_space_after: 8.0,
            body_font: SharedString::from(SYSTEM_UI_FONT),
            body_font_fallbacks: fallback_chain(UI_FONT_FALLBACKS),
            ui_font: SharedString::from(SYSTEM_UI_FONT),
            ui_font_fallbacks: fallback_chain(UI_FONT_FALLBACKS),
            mono_font: SharedString::from(DEFAULT_MONO_FONT),
            mono_font_fallbacks: fallback_chain(MONO_FONT_FALLBACKS),
            base_font_size: 16.0,
            line_height_ratio: 1.6,
            letter_spacing: 0.0,
            blank_line_ratio: 0.5,
            block_spacing: 6.0,
            leaf_spacing: 3.0,
            container_indent: 26.0,
            surface_padding: 10.0,
            corner_radius: 6.0,
            bar_width: 3.0,
            page_margin: 32.0,
            column_max_width: 820.0,
            page_padding_y: 24.0,
            caret_width: 2.0,
            caret_blink_ms: 530,
            shell: ShellTheme::from_palette(palette),
            math_error: palette.red,
            math_block_scale: 1.25,
            math_block_padding: 8.0,
            math_inline_padding_x: 3.0,
            table_rule: palette.decorative_faint,
            table_rule_width: 1.0,
            table_header_background: palette.paper_sunken,
            table_zebra: palette.paper_sunken.opacity(0.5),
            table_header_weight: FontWeight::SEMIBOLD,
            table_cell_padding_x: 10.0,
            table_cell_padding_y: 5.0,
            table_min_column_width: 48.0,
        }
    }

    /// The light theme.
    #[must_use]
    pub fn light() -> Self {
        Self::from_palette(&Palette::light())
    }

    /// The dark theme.
    #[must_use]
    pub fn dark() -> Self {
        Self::from_palette(&Palette::dark())
    }

    /// Whether this theme is drawn for a dark appearance.
    #[must_use]
    pub fn is_dark(&self) -> bool {
        self.shell.dark
    }

    /// Installs the theme as the global one and gives it a fresh epoch, so
    /// every cached layout made under the previous theme is dropped. The
    /// component layer, when initialised, is re-derived from it.
    pub fn install(mut self, cx: &mut App) {
        self.epoch = cx.try_global::<Self>().map_or(1, |old| old.epoch + 1);
        crate::components::sync_theme(&self, cx);
        cx.set_global(self);
    }

    /// The installed theme, or the light theme when none was installed.
    #[must_use]
    pub fn current(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_else(Self::light)
    }

    /// The colour of a CST-derived Markdown token in Source mode.
    #[must_use]
    pub fn token_color(&self, token: TokenClass) -> Hsla {
        match token {
            TokenClass::Text => self.text,
            TokenClass::Heading => self.syntax.heading,
            TokenClass::Marker => self.syntax.marker,
            TokenClass::Delimiter => self.syntax.delimiter,
            TokenClass::Code => self.syntax.code,
            TokenClass::Math => self.syntax.math,
            TokenClass::Link => self.link,
            TokenClass::LinkTarget => self.syntax.link_target,
            TokenClass::Frontmatter => self.syntax.frontmatter,
            TokenClass::Table => self.syntax.table,
            TokenClass::Html => self.syntax.html,
        }
    }

    /// The colour of a cached grammar-independent code scope.
    #[must_use]
    pub fn scope_color(&self, scope: CodeScope) -> Hsla {
        match scope {
            CodeScope::Keyword => self.syntax.keyword,
            CodeScope::String => self.syntax.string,
            CodeScope::Number => self.syntax.number,
            CodeScope::Comment => self.syntax.comment,
            CodeScope::Function => self.syntax.function,
            CodeScope::Type => self.syntax.ty,
            CodeScope::Variable => self.syntax.variable,
            CodeScope::Property => self.syntax.property,
            CodeScope::Operator => self.syntax.operator,
            CodeScope::Punctuation => self.syntax.punctuation,
            CodeScope::Constant => self.syntax.constant,
            CodeScope::Tag => self.syntax.tag,
            CodeScope::Attribute => self.syntax.attribute,
            CodeScope::Escape => self.syntax.escape,
            CodeScope::Embedded => self.syntax.embedded,
        }
    }

    /// The accent colour of a callout of `kind` (lowercase, `note` for
    /// `[!NOTE]`).
    #[must_use]
    pub fn callout_accent(&self, kind: &str) -> Hsla {
        match kind {
            "tip" | "success" | "check" | "done" => self.callout_tip,
            "warning" | "caution" | "attention" | "question" => self.callout_warning,
            "danger" | "error" | "bug" | "failure" => self.callout_danger,
            _ => self.callout_info,
        }
    }

    /// A text-system-independent icon for the semantic callout family.
    #[must_use]
    pub fn callout_icon(&self, kind: &str) -> &'static str {
        match kind {
            "tip" | "success" | "check" | "done" => "✓",
            "warning" | "caution" | "attention" | "question" => "⚠",
            "danger" | "error" | "bug" | "failure" => "×",
            _ => "ⓘ",
        }
    }

    /// The font size of a heading of `level` (1 to 6; other values clamp).
    #[must_use]
    pub fn heading_size(&self, level: u8) -> f32 {
        let index = usize::from(level.clamp(1, 6) - 1);
        self.base_font_size * self.heading_scale.get(index).copied().unwrap_or(1.0)
    }
}

impl Global for Theme {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heading_size_clamps_and_scales() {
        let theme = Theme::light();
        assert_eq!(theme.heading_size(1), theme.base_font_size * 2.0);
        assert_eq!(theme.heading_size(0), theme.heading_size(1));
        assert_eq!(theme.heading_size(9), theme.heading_size(6));
    }

    #[test]
    fn font_stacks_include_explicit_cjk_and_emoji_fallbacks() {
        let theme = Theme::light();
        for chain in [
            &theme.body_font_fallbacks,
            &theme.ui_font_fallbacks,
            &theme.mono_font_fallbacks,
        ] {
            let families = chain.fallback_list();
            assert!(families.len() >= 4);
            assert!(families.iter().any(|family| {
                family.contains("CJK") || family.contains("YaHei") || family.contains("PingFang")
            }));
            assert!(families.iter().any(|family| family.contains("Emoji")));
        }
        assert_eq!(theme.body_font_fallbacks, theme.ui_font_fallbacks);
    }

    #[test]
    fn light_and_dark_differ() {
        let light = Theme::light();
        let dark = Theme::dark();
        assert_ne!(light, dark);
        assert_ne!(light.callout_accent("note"), light.callout_accent("danger"));
        assert_ne!(
            light.token_color(TokenClass::Heading),
            dark.token_color(TokenClass::Heading)
        );
        assert_ne!(
            light.scope_color(CodeScope::Keyword),
            dark.scope_color(CodeScope::Keyword)
        );
    }
}
