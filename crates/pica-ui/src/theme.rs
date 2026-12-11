//! Rune-native visual tokens, `rune-kit::Kit` derivation, syntax palette, and
//! `rune-mermaid` styling for the Pica workbench.
//!
//! All colors use perceptually uniform OKLCH/OKLCHA tokens so Rune's OKLab
//! interpolation transitions smoothly across Light/Dark theme previews and
//! hover/press states while maintaining WCAG 4.5:1 contrast for readable copy.

use pica_settings::AccentPalette;
#[cfg(test)]
use pica_settings::TypographySettings;
use rune::{
    Color, Cursor, El, Key, KeyEvent, Shadow, Spring, TextStyle, Tx, el, oklch, oklcha, row, text,
};
use rune_kit::diff::DiffLook;
use rune_kit::{Kit, Motion, PaletteFocus, PaletteSeed, Radius};
use rune_mermaid::DiagramStyle;

/// Tree-sitter / fenced-code semantic highlight scope.
#[cfg_attr(not(feature = "syntax-highlighting"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CodeScope {
    /// Comment text.
    Comment,
    /// Language keyword (`fn`, `let`, `if`, `return`, ...).
    Keyword,
    /// String literal.
    String,
    /// Numeric literal.
    Number,
    /// Boolean / null constant.
    Constant,
    /// Type or trait name.
    Type,
    /// Function or method name.
    Function,
    /// Property or field name.
    Property,
    /// Operator token.
    Operator,
    /// Punctuation or delimiter.
    Punctuation,
    /// Attribute / decorator / macro.
    Attribute,
    /// Variable or parameter identifier.
    Variable,
    /// Markup tag name.
    Tag,
    /// Escape sequence inside a string.
    Escape,
    /// Embedded / special token.
    Embedded,
}

/// Callout admonition family (`[!NOTE]`, `[!TIP]`, `[!WARNING]`, `[!CAUTION]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CalloutFamily {
    /// Informational note / abstract / info / todo.
    Info,
    /// Tip / hint / success / check / example.
    Success,
    /// Warning / caution / attention / question.
    Warning,
    /// Danger / error / failure / bug.
    Danger,
}

impl CalloutFamily {
    /// Classifies a GitHub/Obsidian callout kind string.
    #[must_use]
    pub fn from_kind(kind: &str) -> Self {
        match kind.to_ascii_lowercase().as_str() {
            "tip" | "hint" | "important" | "success" | "check" | "done" | "example" => {
                Self::Success
            }
            "warning" | "caution" | "attention" | "question" | "help" | "faq" => Self::Warning,
            "danger" | "error" | "failure" | "fail" | "missing" | "bug" => Self::Danger,
            _ => Self::Info,
        }
    }
}

/// Syntax and Markdown token palette derived from light/dark appearance.
#[derive(Clone, Copy, Debug)]
pub struct SyntaxColors {
    /// Structural Markdown delimiters (`#`, `*`, `` ` ``, `>`).
    pub syntax_delimiter: Color,
    /// Heading ink.
    pub heading: Color,
    /// Link text and URL accent.
    pub link: Color,
    /// Inline / fenced code text.
    pub code: Color,
    /// Comment color.
    pub comment: Color,
    /// Keyword color.
    pub keyword: Color,
    /// String literal color.
    pub string: Color,
    /// Number / constant color.
    pub number: Color,
    /// Type / class name color.
    pub ty: Color,
    /// Function / method name color.
    pub function: Color,
    /// Property / attribute color.
    pub property: Color,
    /// Operator / tag color.
    pub operator: Color,
}

impl SyntaxColors {
    /// Builds accessible syntax colors for `dark` or light surfaces (cool slate &
    /// warm editorial coral/amber accents — no green cast).
    #[must_use]
    pub fn new(dark: bool) -> Self {
        if dark {
            Self {
                syntax_delimiter: oklch(0.58, 0.014, 255.0),
                heading: oklch(0.855, 0.007, 252.0),
                link: oklch(0.73, 0.105, 252.0),
                code: oklch(0.76, 0.082, 26.0),
                comment: oklch(0.59, 0.012, 255.0),
                keyword: oklch(0.74, 0.105, 298.0),
                string: oklch(0.76, 0.082, 76.0),
                number: oklch(0.76, 0.095, 48.0),
                ty: oklch(0.75, 0.088, 212.0),
                function: oklch(0.75, 0.095, 252.0),
                property: oklch(0.76, 0.082, 24.0),
                operator: oklch(0.72, 0.048, 232.0),
            }
        } else {
            Self {
                syntax_delimiter: oklch(0.54, 0.015, 255.0),
                heading: oklch(0.22, 0.016, 255.0),
                link: oklch(0.47, 0.140, 254.0),
                code: oklch(0.47, 0.125, 24.0),
                comment: oklch(0.52, 0.015, 255.0),
                keyword: oklch(0.45, 0.155, 298.0),
                string: oklch(0.47, 0.120, 68.0),
                number: oklch(0.48, 0.135, 44.0),
                ty: oklch(0.44, 0.115, 212.0),
                function: oklch(0.45, 0.140, 252.0),
                property: oklch(0.48, 0.125, 24.0),
                operator: oklch(0.46, 0.055, 232.0),
            }
        }
    }

    /// Maps a fenced-code [`CodeScope`] to a theme color.
    #[must_use]
    pub fn code_scope_color(self, scope: CodeScope, ink: Color) -> Color {
        match scope {
            CodeScope::Comment => self.comment,
            CodeScope::Keyword => self.keyword,
            CodeScope::String => self.string,
            CodeScope::Number | CodeScope::Constant => self.number,
            CodeScope::Type => self.ty,
            CodeScope::Function => self.function,
            CodeScope::Property | CodeScope::Attribute => self.property,
            CodeScope::Operator | CodeScope::Tag => self.operator,
            CodeScope::Punctuation => self.syntax_delimiter,
            CodeScope::Escape | CodeScope::Embedded => self.code,
            CodeScope::Variable => ink,
        }
    }
}

/// Visual color tokens for titlebar and split-pane tabs (both active and inactive).
///
/// Uses pure tonal lightness hierarchy over [`WorkbenchTheme::titlebar_bg`] with
/// zero borders and zero accent bars so tabs read cleanly through depth alone.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TabChromeColors {
    /// Tab pill background fill.
    pub fill: Color,
    /// Tab pill hover fill.
    pub hover: Color,
    /// Tab title text color.
    pub label: Color,
    /// Close `×` glyph color.
    pub close_icon: Color,
    /// Subtle drop-shadow `(offset_y, blur, color)` for lifted active Light tabs.
    pub shadow: Option<(f32, f32, Color)>,
}

/// Colours and type used by the Rune workbench.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WorkbenchTheme {
    /// Whether dark surfaces are active.
    pub dark: bool,
    /// Window background, behind the tabs and page.
    pub canvas: Color,
    /// Uninterrupted document surface.
    pub paper: Color,
    /// Raised panel/popover surface.
    pub raised: Color,
    /// Sunken code/table/well surface.
    pub sunken: Color,
    /// Strong foreground for the title and document text.
    pub ink: Color,
    /// Distinct default color for Markdown `**strong**` emphasis so key terms
    /// scan effortlessly in both CJK and Latin prose (customizable via `[styles.strong]`).
    pub strong: Color,
    /// Readable secondary information.
    pub muted: Color,
    /// Structural rules and inactive tab boundaries.
    pub rule: Color,
    /// Subtle hover and active navigation washes.
    pub hover: Color,
    pub active_tab: Color,
    /// The one accent: keyboard focus, caret and active-tab marker.
    pub accent: Color,
    /// Selection wash, intentionally distinct from preedit.
    pub selection: Color,
    /// Find match highlight wash.
    pub find_match: Color,
    /// Active find match highlight wash.
    pub find_active: Color,
    /// Transient Agent edit annotation wash.
    pub agent_highlight: Color,
    /// IME marked text and its underline.
    pub preedit: Color,
    /// Error text and the unsaved-changes close message.
    pub error: Color,
    /// Warning text and diagnostic squiggle.
    pub warning: Color,
    /// Informational accent.
    pub info: Color,
    /// Successful persistence.
    pub saved: Color,
    /// Syntax and code-block palette.
    pub syntax: SyntaxColors,
    /// Document title; sans, not a marketing headline.
    pub title: TextStyle,
    /// Panel / dialog heading typography (`15 / 620 / lh 20`).
    #[allow(dead_code)]
    pub heading_md: TextStyle,
    /// Card / section heading typography (`13.5 / 620 / lh 18`).
    pub heading_sm: TextStyle,
    /// Compact tab and control typography (`13 / 460 / lh 19`).
    pub ui: TextStyle,
    /// Emphasized control / button typography (`12.5 / 580 / lh 17`).
    #[allow(dead_code)]
    pub ui_strong: TextStyle,
    /// Compact subsection & selected row title typography (`12 / 560 / lh 16`).
    pub label_sm: TextStyle,
    /// Small supporting copy, with enough leading to stay legible (`12 / 420 / lh 17`).
    pub detail: TextStyle,
    /// Secondary metadata & chip typography (`11 / 460 / lh 15`).
    pub caption: TextStyle,
    /// Emphasized badge & compact action label typography (`11 / 560 / lh 14`).
    pub caption_strong: TextStyle,
    /// Micro status bar & column caption typography (`10.5 / 480 / lh 14`).
    pub micro: TextStyle,
    /// Compact monospace metadata (`11 / 460 / lh 15 mono`).
    pub mono_sm: TextStyle,
    /// Tiny monospace badge & counter typography (`10.5 / 480 / lh 14 mono`).
    pub mono_xs: TextStyle,
    /// Raw Markdown editing; the mono face is structural, not decoration.
    pub source: TextStyle,
    /// Live body copy typography.
    pub body: TextStyle,
}

impl WorkbenchTheme {
    /// Resolves the restrained cool-slate palette with the default `Indigo` accent.
    #[must_use]
    pub(crate) fn new(dark: bool) -> Self {
        Self::with_accent(dark, AccentPalette::default())
    }

    /// Resolves the restrained cool-slate palette with an explicit [`AccentPalette`].
    #[must_use]
    pub(crate) fn with_accent(dark: bool, palette: AccentPalette) -> Self {
        let syntax = SyntaxColors::new(dark);
        let accent = accent_color(palette, dark);
        let title = TextStyle::new(23.0, 520.0).lh(31.0);
        let heading_md = TextStyle::new(15.0, 620.0).lh(20.0);
        let heading_sm = TextStyle::new(13.5, 620.0).lh(18.0);
        let ui = TextStyle::new(13.0, 460.0).lh(19.0);
        let ui_strong = TextStyle::new(12.5, 580.0).lh(17.0);
        let label_sm = TextStyle::new(12.0, 560.0).lh(16.0);
        let detail = TextStyle::new(12.0, 420.0).lh(17.0);
        let caption = TextStyle::new(11.0, 460.0).lh(15.0);
        let caption_strong = TextStyle::new(11.0, 560.0).lh(14.0);
        let micro = TextStyle::new(10.5, 480.0).lh(14.0);
        let mono_sm = TextStyle::new(11.0, 460.0).lh(15.0).mono();
        let mono_xs = TextStyle::new(10.5, 480.0).lh(14.0).mono();
        let source = TextStyle::new(14.0, 400.0).lh(23.0).mono();
        let body = TextStyle::new(16.0, 400.0).lh(28.0);
        if dark {
            Self {
                dark: true,
                // Velvety warm-neutral charcoal surfaces & glare-free pearl ink
                // (~9.3:1 body contrast, eliminating OLED halation on long sessions).
                canvas: oklch(0.192, 0.006, 255.0),
                paper: oklch(0.222, 0.006, 255.0),
                raised: oklch(0.262, 0.007, 255.0),
                sunken: oklch(0.196, 0.006, 255.0),
                ink: oklch(0.812, 0.008, 250.0),
                strong: oklch(0.812, 0.062, 72.0),
                muted: oklch(0.642, 0.009, 255.0),
                // Opaque low-contrast hairline: avoids linear-light sRGB alpha blowup on dark GPU surfaces.
                rule: oklch(0.285, 0.006, 255.0),
                hover: oklcha(0.64, 0.007, 255.0, 0.055),
                active_tab: oklcha(0.66, 0.008, 255.0, 0.088),
                accent,
                selection: accent.alpha(0.30),
                find_match: oklch(0.68, 0.105, 78.0).alpha(0.28),
                find_active: oklch(0.74, 0.125, 62.0).alpha(0.50),
                agent_highlight: oklch(0.68, 0.10, 275.0).alpha(0.20),
                preedit: oklch(0.76, 0.088, 212.0),
                error: oklch(0.72, 0.115, 24.0),
                warning: oklch(0.77, 0.102, 76.0),
                info: oklch(0.73, 0.095, 246.0),
                saved: oklch(0.72, 0.088, 222.0),
                syntax,
                title,
                heading_md,
                heading_sm,
                ui,
                ui_strong,
                label_sm,
                detail,
                caption,
                caption_strong,
                micro,
                mono_sm,
                mono_xs,
                source,
                body,
            }
        } else {
            Self {
                dark: false,
                canvas: oklch(0.958, 0.003, 255.0),
                paper: oklch(0.992, 0.002, 255.0),
                raised: oklch(0.998, 0.001, 255.0),
                sunken: oklch(0.948, 0.003, 255.0),
                ink: oklch(0.242, 0.010, 255.0),
                strong: oklch(0.320, 0.105, 256.0),
                muted: oklch(0.515, 0.009, 255.0),
                rule: oklch(0.892, 0.005, 255.0),
                hover: oklcha(0.25, 0.010, 255.0, 0.042),
                active_tab: oklcha(0.25, 0.012, 255.0, 0.068),
                accent,
                selection: accent.alpha(0.24),
                find_match: oklch(0.84, 0.13, 86.0).alpha(0.42),
                find_active: oklch(0.76, 0.15, 62.0).alpha(0.60),
                agent_highlight: oklch(0.68, 0.11, 275.0).alpha(0.18),
                preedit: oklch(0.45, 0.10, 215.0),
                error: oklch(0.48, 0.135, 24.0),
                warning: oklch(0.52, 0.13, 68.0),
                info: oklch(0.47, 0.13, 250.0),
                saved: oklch(0.47, 0.11, 224.0),
                syntax,
                title,
                heading_md,
                heading_sm,
                ui,
                ui_strong,
                label_sm,
                detail,
                caption,
                caption_strong,
                micro,
                mono_sm,
                mono_xs,
                source,
                body,
            }
        }
    }

    /// Applies user [`TypographySettings`] on top of this theme.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_typography(mut self, typography: TypographySettings) -> Self {
        let size = typography.font_size;
        let line = (size * typography.line_height).round().max(size + 4.0);
        let tracking = typography.letter_spacing;
        self.body = TextStyle::new(size, 400.0).lh(line).tracking(tracking);
        self.source = TextStyle::new((size - 1.0).max(10.0), 400.0)
            .lh(line)
            .tracking(tracking)
            .mono();
        self.title = TextStyle::new((size * 1.44).round(), 560.0)
            .lh((size * 1.44 * 1.32).round())
            .tracking(tracking * 0.5);
        self
    }

    /// Heading typography scaled proportionally from the active body font size.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn heading_style(self, level: u8) -> TextStyle {
        let base = self.body.size;
        let (factor, weight, tracking) = match level {
            1 => (1.72, 700.0, -0.45),
            2 => (1.38, 660.0, -0.25),
            3 => (1.16, 620.0, -0.10),
            4 => (1.04, 600.0, 0.0),
            _ => (1.0, 580.0, 0.0),
        };
        let size = (base * factor).round();
        let lh = (size * 1.34).round().max(size + 6.0);
        TextStyle::new(size, weight).lh(lh).tracking(tracking)
    }

    /// Accent and subtle background tint for a callout family.
    #[must_use]
    pub(crate) fn callout_colors(self, family: CalloutFamily) -> (Color, Color) {
        let accent = match family {
            CalloutFamily::Info => self.info,
            CalloutFamily::Success => self.saved,
            CalloutFamily::Warning => self.warning,
            CalloutFamily::Danger => self.error,
        };
        (accent, accent.alpha(if self.dark { 0.13 } else { 0.08 }))
    }

    /// Recessed tonal tray surface for the window titlebar and split-pane tab strips.
    ///
    /// Sits slightly deeper than `canvas` so borderless inactive and active tab pills
    /// establish a clean three-step lightness elevation without needing borders or accent bars.
    #[must_use]
    pub(crate) fn titlebar_bg(self) -> Color {
        if self.dark {
            oklch(0.158, 0.005, 255.0)
        } else {
            oklch(0.908, 0.004, 255.0)
        }
    }

    /// Compact, calm typography for window titlebar and split-pane tab titles.
    #[must_use]
    pub(crate) fn tab_label_font(self, active: bool, is_preview: bool) -> TextStyle {
        let base = TextStyle::new(11.5, if active { 520.0 } else { 420.0 }).lh(15.0);
        if is_preview { base.italic() } else { base }
    }

    /// Compact typography for left-sidebar file and folder tree rows.
    #[must_use]
    pub(crate) fn tree_row_font(self, active: bool) -> TextStyle {
        TextStyle::new(11.5, if active { 500.0 } else { 420.0 }).lh(15.0)
    }

    /// Compact typography for the left-sidebar workspace root header.
    #[must_use]
    pub(crate) fn tree_header_font(self) -> TextStyle {
        TextStyle::new(12.0, 520.0).lh(16.0)
    }

    /// Calm, flat matte `(track_fill, thumb_fill)` tokens for [`pica_switch`],
    /// avoiding 3D glass highlights or glowing gradients.
    #[must_use]
    pub(crate) fn switch_colors(self, checked: bool, disabled: bool) -> (Color, Color) {
        let mix = |a: Color, b: Color, t: f32| Color {
            r: a.r * (1.0 - t) + b.r * t,
            g: a.g * (1.0 - t) + b.g * t,
            b: a.b * (1.0 - t) + b.b * t,
            a: 1.0,
        };
        let (track, thumb) = if checked {
            if self.dark {
                // Deepen dark accent slightly so the pill reads calm and matte with zero glow.
                let matte_on = mix(self.accent, oklch(0.16, 0.006, 255.0), 0.54);
                (matte_on, oklch(0.965, 0.003, 255.0))
            } else {
                (self.accent, oklch(0.995, 0.001, 255.0))
            }
        } else if self.dark {
            (oklch(0.300, 0.006, 255.0), oklch(0.755, 0.006, 255.0))
        } else {
            (oklch(0.755, 0.006, 255.0), oklch(0.995, 0.001, 255.0))
        };
        if disabled {
            (track.alpha(0.45), thumb.alpha(0.65))
        } else {
            (track, thumb)
        }
    }

    /// Pure-tonal, borderless chrome tokens for titlebar and split-pane tabs
    /// across Dark and Light themes.
    ///
    /// Three calm lightness steps over [`Self::titlebar_bg`] (`strip -> inactive -> active`):
    /// - Dark: `0.158` tray -> `0.206` quiet inactive pill -> `0.288` lifted active pill.
    /// - Light: `0.908` tray -> `0.948` quiet inactive pill -> `0.998` lifted paper-white active pill.
    #[must_use]
    pub(crate) fn tab_chrome(self, active: bool) -> TabChromeColors {
        if self.dark {
            if active {
                TabChromeColors {
                    fill: oklch(0.288, 0.007, 255.0),
                    hover: oklch(0.312, 0.007, 255.0),
                    label: oklch(0.955, 0.004, 250.0),
                    close_icon: oklch(0.760, 0.008, 255.0),
                    shadow: None,
                }
            } else {
                TabChromeColors {
                    fill: oklch(0.206, 0.006, 255.0),
                    hover: oklch(0.240, 0.006, 255.0),
                    label: oklch(0.675, 0.008, 255.0),
                    close_icon: oklch(0.545, 0.008, 255.0),
                    shadow: None,
                }
            }
        } else if active {
            TabChromeColors {
                fill: oklch(0.998, 0.001, 255.0),
                hover: oklch(1.000, 0.000, 255.0),
                label: oklch(0.205, 0.010, 255.0),
                close_icon: oklch(0.420, 0.009, 255.0),
                shadow: Some((1.0, 3.0, Color::BLACK.alpha(0.08))),
            }
        } else {
            TabChromeColors {
                fill: oklch(0.948, 0.003, 255.0),
                hover: oklch(0.970, 0.003, 255.0),
                label: oklch(0.420, 0.009, 255.0),
                close_icon: oklch(0.545, 0.008, 255.0),
                shadow: None,
            }
        }
    }

    /// High-contrast `(fill, border, ink)` tokens for `H1`–`H6` heading-level
    /// badges across the Outline inspector, Live Preview, and Style Studio.
    ///
    /// Never calls `.alpha(...)` on already-translucent tokens like `hover`
    /// (which would overwrite their low alpha and create a muddy mid-gray fill);
    /// every level meets WCAG >= 4.5:1 contrast over both `canvas` and `paper`.
    #[must_use]
    pub(crate) fn heading_badge_colors(self, level: u8, revealed: bool) -> (Color, Color, Color) {
        let mix = |a: Color, b: Color, t: f32| Color {
            r: a.r * (1.0 - t) + b.r * t,
            g: a.g * (1.0 - t) + b.g * t,
            b: a.b * (1.0 - t) + b.b * t,
            a: 1.0,
        };
        let clamped = level.clamp(1, 6);
        let lift_target = if self.dark {
            oklch(0.905, 0.006, 250.0)
        } else {
            self.ink
        };
        if revealed {
            let accent_ink = mix(
                self.accent,
                lift_target,
                if self.dark { 0.56 } else { 0.44 },
            );
            (
                self.accent.alpha(if self.dark { 0.14 } else { 0.11 }),
                self.accent.alpha(if self.dark { 0.36 } else { 0.30 }),
                accent_ink,
            )
        } else if clamped <= 2 {
            let accent_ink = mix(
                self.accent,
                lift_target,
                if self.dark { 0.48 } else { 0.38 },
            );
            (
                self.accent.alpha(if self.dark { 0.12 } else { 0.09 }),
                self.accent.alpha(if self.dark { 0.30 } else { 0.24 }),
                accent_ink,
            )
        } else {
            (
                if self.dark {
                    oklch(0.268, 0.006, 255.0)
                } else {
                    oklch(0.924, 0.004, 255.0)
                },
                if self.dark {
                    oklch(0.352, 0.007, 255.0)
                } else {
                    oklch(0.842, 0.006, 255.0)
                },
                if self.dark {
                    oklch(0.825, 0.006, 255.0)
                } else {
                    oklch(0.340, 0.010, 255.0)
                },
            )
        }
    }

    /// Derives a complete `rune-kit::Kit` design system matched to this theme.
    #[must_use]
    pub(crate) fn kit(self) -> Kit {
        let mut kit = Kit::from_palette_focus(
            PaletteSeed {
                bg: self.canvas,
                fg: self.ink,
                accent: self.accent,
            },
            PaletteFocus::Accent,
        );
        kit.c.bg_deep = self.canvas;
        kit.c.page = self.canvas;
        kit.c.bg_base = self.canvas;
        kit.c.layer_01 = self.paper;
        kit.c.layer_02 = self.raised;
        kit.c.text_base = self.ink;
        kit.c.text_muted = self.muted;
        kit.c.border_base = self.rule;
        kit.c.border_muted = if self.dark {
            oklch(0.256, 0.005, 255.0)
        } else {
            oklch(0.918, 0.003, 255.0)
        };
        kit.c.border_strong = if self.dark {
            oklch(0.342, 0.006, 255.0)
        } else {
            oklch(0.820, 0.006, 255.0)
        };
        kit.c.hover = self.hover;
        kit.c.bg_accent = self.accent;
        kit.c.text_accent = self.accent;
        kit.c.border_focus = self.accent;
        // High-contrast label color over the active accent button surface.
        let on_accent = if self.dark {
            oklch(0.16, 0.015, 255.0)
        } else {
            oklch(0.99, 0.003, 255.0)
        };
        kit.c.bg_contrast = self.accent;
        kit.c.text_contrast = on_accent;
        kit.c.bg_icon_button_contrast = self.accent;
        kit.c.submit_fg = on_accent;
        kit.c.scrim = Color::BLACK.alpha(if self.dark { 0.56 } else { 0.34 });
        kit.ty.ui = self.ui;
        kit.ty.body = self.body;
        kit.ty.mono = self.source;
        kit.radius = Radius {
            xs: 2.0,
            sm: 4.0,
            md: 6.0,
            lg: 8.0,
            xl: 10.0,
        };
        kit.motion = Motion {
            control: Spring::new(0.2, 0.0),
            overlay: Spring::new(0.24, 0.0),
            disclosure: Spring::new(0.3, 0.0),
            ..Motion::default()
        };
        let shadow_alpha = if self.dark { 0.34 } else { 0.08 };
        kit.elevation.raised = vec![Shadow {
            x: 0.0,
            y: 1.0,
            blur: 3.0,
            spread: 0.0,
            color: Color::BLACK.alpha(shadow_alpha),
            inset: false,
        }];
        kit.elevation.floating = vec![Shadow {
            x: 0.0,
            y: 6.0,
            blur: 18.0,
            spread: -2.0,
            color: Color::BLACK.alpha(shadow_alpha * 1.6),
            inset: false,
        }];
        kit.elevation.overlay = vec![Shadow {
            x: 0.0,
            y: 12.0,
            blur: 28.0,
            spread: -4.0,
            color: Color::BLACK.alpha(shadow_alpha * 2.0),
            inset: false,
        }];
        kit.roles.link = Some(self.syntax.link);
        kit.roles.code = Some(self.syntax.code);
        kit.roles.error = Some(self.error);
        kit.roles.meta = Some(self.muted);
        kit
    }

    /// Derives a native GPU `rune-mermaid::DiagramStyle` matched to this theme.
    #[must_use]
    pub(crate) fn mermaid_style(self, max_width: f32) -> DiagramStyle {
        let mut style = DiagramStyle::neutral(self.dark);
        style.text = self.ink;
        style.muted = self.muted;
        style.surface = self.paper;
        style.surface_border = self.rule;
        style.node_fill = self.raised;
        style.node_border = self.accent.alpha(if self.dark { 0.42 } else { 0.36 });
        style.line = self.ink.alpha(0.55);
        style.cluster_fill = self.sunken;
        style.font = TextStyle::new(13.0, 420.0).lh(18.0);
        style.max_width = max_width.max(160.0);
        style
    }

    /// Derives a `rune-kit::diff::DiffLook` matched to this theme.
    #[must_use]
    pub(crate) fn diff_look(self) -> DiffLook {
        DiffLook::from_kit(&self.kit())
    }

    /// Deterministic visual cache signature for `rune::region_with` chrome scoping.
    #[must_use]
    pub(crate) fn cache_signature(self) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.dark.hash(&mut h);
        for c in [
            self.canvas,
            self.paper,
            self.raised,
            self.sunken,
            self.ink,
            self.muted,
            self.rule,
            self.accent,
        ] {
            c.r.to_bits().hash(&mut h);
            c.g.to_bits().hash(&mut h);
            c.b.to_bits().hash(&mut h);
            c.a.to_bits().hash(&mut h);
        }
        self.ui.size.to_bits().hash(&mut h);
        self.detail.size.to_bits().hash(&mut h);
        self.body.size.to_bits().hash(&mut h);
        h.finish()
    }
}

/// Applies Rune's native popover material, elevated tonal surface, crisp
/// hairline border, and soft Gaussian shadow to floating overlays (command
/// palette, quick open, popovers, dialogs) without attaching a GPU
/// `backdrop_blur` copy-src slab that downgrades Metal `framebufferOnly`.
#[must_use]
pub(crate) fn frosted_surface(element: El, theme: WorkbenchTheme, radius: f32) -> El {
    let tint = theme.raised.alpha(if theme.dark { 0.96 } else { 0.98 });
    element
        .system_material(rune::SystemMaterial::Popover)
        .fill(tint)
        .radius(radius)
        .border(1.0, theme.rule.alpha(0.85))
        .box_shadow(Shadow {
            x: 0.0,
            y: 12.0,
            blur: 28.0,
            spread: -4.0,
            color: Color::BLACK.alpha(if theme.dark { 0.42 } else { 0.16 }),
            inset: false,
        })
}

/// Resolves a built-in [`AccentPalette`] to a perceptually calibrated OKLCH color
/// for dark or light mode.
#[must_use]
pub(crate) fn accent_color(palette: AccentPalette, dark: bool) -> Color {
    match (palette, dark) {
        (AccentPalette::Indigo, true) => oklch(0.71, 0.115, 258.0),
        (AccentPalette::Indigo, false) => oklch(0.49, 0.145, 258.0),
        (AccentPalette::Amber, true) => oklch(0.79, 0.115, 70.0),
        (AccentPalette::Amber, false) => oklch(0.52, 0.135, 60.0),
        (AccentPalette::Coral, true) => oklch(0.73, 0.125, 26.0),
        (AccentPalette::Coral, false) => oklch(0.52, 0.150, 24.0),
        (AccentPalette::Violet, true) => oklch(0.73, 0.125, 294.0),
        (AccentPalette::Violet, false) => oklch(0.49, 0.155, 292.0),
        (AccentPalette::Cyan, true) => oklch(0.75, 0.105, 214.0),
        (AccentPalette::Cyan, false) => oklch(0.48, 0.125, 216.0),
        (AccentPalette::Graphite, true) => oklch(0.78, 0.014, 255.0),
        (AccentPalette::Graphite, false) => oklch(0.36, 0.016, 255.0),
    }
}

/// Resolves a persisted color spec (`#RGB`, `#RRGGBB`, or semantic token name)
/// against `theme`.
#[must_use]
pub(crate) fn resolve_color_spec(raw: &str, theme: WorkbenchTheme) -> Option<Color> {
    let s = raw.trim();
    if s.eq_ignore_ascii_case("accent") {
        return Some(theme.accent);
    }
    if s.eq_ignore_ascii_case("ink") {
        return Some(theme.ink);
    }
    if s.eq_ignore_ascii_case("muted") {
        return Some(theme.muted);
    }
    if s.eq_ignore_ascii_case("indigo") {
        return Some(accent_color(AccentPalette::Indigo, theme.dark));
    }
    if s.eq_ignore_ascii_case("amber") {
        return Some(accent_color(AccentPalette::Amber, theme.dark));
    }
    if s.eq_ignore_ascii_case("coral") {
        return Some(accent_color(AccentPalette::Coral, theme.dark));
    }
    if s.eq_ignore_ascii_case("violet") {
        return Some(accent_color(AccentPalette::Violet, theme.dark));
    }
    if s.eq_ignore_ascii_case("cyan") {
        return Some(accent_color(AccentPalette::Cyan, theme.dark));
    }
    if s.eq_ignore_ascii_case("rose") {
        return Some(if theme.dark {
            oklch(0.75, 0.12, 355.0)
        } else {
            oklch(0.50, 0.15, 355.0)
        });
    }
    parse_hex_color(s)
}

/// Parses `#RGB` or `#RRGGBB` sRGB hex strings into linear [`rune::Color`].
#[must_use]
pub(crate) fn parse_hex_color(s: &str) -> Option<Color> {
    let h = s.strip_prefix('#')?;
    if !h.is_ascii() {
        return None;
    }
    let decode = |u: u8| -> f32 {
        let c = f32::from(u) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = match h.len() {
        3 => {
            let r = u8::from_str_radix(&h[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&h[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&h[2..3], 16).ok()? * 17;
            (r, g, b)
        }
        6 => {
            let r = u8::from_str_radix(&h[0..2], 16).ok()?;
            let g = u8::from_str_radix(&h[2..4], 16).ok()?;
            let b = u8::from_str_radix(&h[4..6], 16).ok()?;
            (r, g, b)
        }
        _ => return None,
    };
    Some(Color {
        r: decode(r),
        g: decode(g),
        b: decode(b),
        a: 1.0,
    })
}

/// A thin, bright keyboard focus indicator against either paper tone.
#[must_use]
pub(crate) fn focus_color(theme: WorkbenchTheme) -> Color {
    theme.accent
}

/// Restrained, flat matte toggle switch (30×16px pill, 12px solid thumb, zero
/// gloss/gradients/3D shadows) used across Settings and panels.
pub(crate) fn pica_switch<S: 'static>(
    checked: bool,
    label: impl Into<String>,
    show_label: bool,
    disabled: bool,
    theme: WorkbenchTheme,
    on_toggle: impl Fn(&mut S) + 'static,
) -> El {
    pica_switch_tx(
        checked,
        label,
        show_label,
        disabled,
        theme,
        move |s, _tx| {
            on_toggle(s);
        },
    )
}

/// Variant of [`pica_switch`] whose toggle callback also receives `&mut Tx`.
pub(crate) fn pica_switch_tx<S: 'static>(
    checked: bool,
    label: impl Into<String>,
    show_label: bool,
    disabled: bool,
    theme: WorkbenchTheme,
    on_toggle: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let label_str = label.into();
    let (track_fill, thumb_fill) = theme.switch_colors(checked, disabled);
    let track = row()
        .w(30.0)
        .h(16.0)
        .shrink_by(0.0)
        .pl(if checked { 16.0 } else { 2.0 })
        .items_center()
        .radius(8.0)
        .fill(track_fill)
        .motion(Spring::SNAPPY)
        .child(
            el().key("thumb")
                .size(12.0, 12.0)
                .shrink_by(0.0)
                .radius(6.0)
                .fill(thumb_fill)
                .a11y_hidden(),
        );

    let mut root = row()
        .role("switch")
        .label(label_str.clone())
        .checked(checked)
        .disabled(disabled)
        .shrink_by(0.0)
        .items_center()
        .gap(if show_label { 8.0 } else { 0.0 })
        .radius(8.0)
        .focus_ring(1.5, 2.0, focus_color(theme));

    if !disabled {
        let on_toggle = std::rc::Rc::new(on_toggle);
        let on_press_cb = std::rc::Rc::clone(&on_toggle);
        root = root
            .focusable(true)
            .cursor(Cursor::Pointer)
            .on_press_tx(move |s: &mut S, tx| on_press_cb(s, tx))
            .on_key(move |s: &mut S, ev: &KeyEvent, tx| {
                let plain = !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.alt && !ev.mods.shift;
                let activate =
                    matches!(&ev.key, Key::Enter) || matches!(&ev.key, Key::Text(ch) if ch == " ");
                if plain && activate {
                    on_toggle(s, tx);
                    true
                } else {
                    false
                }
            });
    }

    root = root.child(track);
    if show_label {
        root = root.child(
            text(label_str)
                .font(theme.detail)
                .color(if disabled { theme.muted } else { theme.ink })
                .a11y_hidden(),
        );
    }
    root
}

/// Platform-native CJK sans fallback stack matching Rune's `TextSystem` Chinese
/// cascade (avoiding PingFang's `hvgl` table on Apple platforms while keeping
/// fullwidth CJK parentheses `（）` and punctuation identical across bold/Latin
/// run boundaries).
#[must_use]
pub(crate) const fn platform_cjk_sans_stack() -> &'static str {
    #[cfg(target_vendor = "apple")]
    {
        "Hiragino Sans GB, Heiti SC, Heiti TC, Hiragino Sans"
    }
    #[cfg(windows)]
    {
        "Microsoft YaHei, SimHei"
    }
    #[cfg(not(any(target_vendor = "apple", windows)))]
    {
        "Noto Sans CJK SC, Source Han Sans SC, WenQuanYi Micro Hei, WenQuanYi Zen Hei, Droid Sans Fallback"
    }
}

/// Returns `true` if `ch` is a CJK fullwidth punctuation or bracket codepoint whose
/// Unicode Script is `Common` (`Zyyy`) and would otherwise be hijacked by Latin/Symbol
/// fallback fonts (`.SF NS`, `DejaVu Sans`) when a preceding `**bold**` or `*italic*`
/// `Span` splits the shaping run right before `（English）`.
#[inline]
#[must_use]
pub(crate) const fn is_cjk_fullwidth_punctuation(ch: char) -> bool {
    matches!(
        ch,
        '\u{3000}'..='\u{303F}'
            | '\u{FE10}'..='\u{FE1F}'
            | '\u{FE30}'..='\u{FE6F}'
            | '\u{FF01}'..='\u{FF60}'
    )
}

#[inline]
const fn is_cjk_ideograph_or_kana(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
    )
}

fn is_pure_latin_sans_preset(family: &str) -> bool {
    let head = family
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches(['"', '\'']);
    matches!(
        head.to_ascii_lowercase().as_str(),
        "" | "inter"
            | "system-ui"
            | "sans-serif"
            | "sf pro"
            | "sf pro text"
            | ".sf ns"
            | "helvetica"
            | "helvetica neue"
            | "arial"
            | "georgia"
            | "times new roman"
            | "segoe ui"
    )
}

/// Builds [`rune::SpanStyle`] family overrides for CJK fullwidth punctuation runs
/// outside monospace [`rune::Span`]s so style-run splits (such as `**智能体**（Agent）`)
/// never cause UAX #24 `Latn` script propagation to render `（` / `）` with `.SF NS`
/// or `DejaVu Sans` instead of the CJK font.
#[must_use]
pub(crate) fn cjk_punctuation_span_styles(
    text: &str,
    spans: &[rune::Span],
    user_sans_family: Option<&str>,
) -> Vec<rune::SpanStyle> {
    if text.is_ascii() {
        return Vec::new();
    }
    let family_stack = match user_sans_family.map(str::trim).filter(|s| !s.is_empty()) {
        Some(custom) if !is_pure_latin_sans_preset(custom) => {
            format!("{custom}, {}", platform_cjk_sans_stack())
        }
        _ => platform_cjk_sans_stack().to_owned(),
    };
    let in_mono = |byte_idx: usize| -> bool {
        let idx = byte_idx as u32;
        spans
            .iter()
            .any(|s| s.mono && idx >= s.start && idx < s.end)
    };

    let has_cjk_context = text.chars().any(is_cjk_ideograph_or_kana);
    let mut out = Vec::new();
    let mut run_start: Option<usize> = None;
    let mut run_end: usize = 0;

    for (idx, ch) in text.char_indices() {
        let is_ambiguous_cjk_punct =
            has_cjk_context && matches!(ch, '\u{2014}' | '\u{2026}' | '\u{2018}'..='\u{201D}');
        if (is_cjk_fullwidth_punctuation(ch) || is_ambiguous_cjk_punct) && !in_mono(idx) {
            let end = idx + ch.len_utf8();
            if run_start.is_none() {
                run_start = Some(idx);
            }
            run_end = end;
        } else if let Some(start) = run_start.take() {
            out.push(rune::SpanStyle::new(start, run_end).family(family_stack.as_str()));
        }
    }
    if let Some(start) = run_start {
        out.push(rune::SpanStyle::new(start, run_end).family(family_stack.as_str()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn composite_over(fg: Color, bg: Color) -> Color {
        let a = fg.a.clamp(0.0, 1.0);
        Color {
            r: fg.r * a + bg.r * (1.0 - a),
            g: fg.g * a + bg.g * (1.0 - a),
            b: fg.b * a + bg.b * (1.0 - a),
            a: 1.0,
        }
    }

    fn wcag_contrast(fg: Color, bg: Color) -> f32 {
        let lum = |c: Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
        let l1 = lum(fg).max(lum(bg));
        let l2 = lum(fg).min(lum(bg));
        (l1 + 0.05) / (l2 + 0.05)
    }

    #[test]
    fn heading_badges_and_outline_tiers_meet_wcag_aa_contrast_across_all_palettes() {
        let palettes = [
            AccentPalette::Indigo,
            AccentPalette::Amber,
            AccentPalette::Coral,
            AccentPalette::Violet,
            AccentPalette::Cyan,
            AccentPalette::Graphite,
        ];
        for dark in [false, true] {
            for palette in palettes {
                let theme = WorkbenchTheme::with_accent(dark, palette);
                for surface in [theme.canvas, theme.paper] {
                    for level in 1..=6 {
                        for revealed in [false, true] {
                            let (fill, _border, ink) = theme.heading_badge_colors(level, revealed);
                            let pill_bg = composite_over(fill, surface);
                            let fg = composite_over(ink, pill_bg);
                            let ratio = wcag_contrast(fg, pill_bg);
                            assert!(
                                ratio >= 4.5,
                                "heading badge H{level} (dark={dark}, palette={palette:?}, revealed={revealed}) contrast {ratio:.2} < 4.5"
                            );
                        }
                    }
                    // Outline secondary text (muted) must also remain comfortably legible over canvas/paper.
                    let muted_fg = composite_over(theme.muted, surface);
                    let muted_ratio = wcag_contrast(muted_fg, surface);
                    assert!(
                        muted_ratio >= 4.2,
                        "muted ink (dark={dark}, palette={palette:?}) contrast {muted_ratio:.2} < 4.2"
                    );
                }
            }
        }
    }

    #[test]
    fn flat_matte_switch_colors_meet_contrast_across_all_palettes() {
        let palettes = [
            AccentPalette::Indigo,
            AccentPalette::Amber,
            AccentPalette::Coral,
            AccentPalette::Violet,
            AccentPalette::Cyan,
            AccentPalette::Graphite,
        ];
        for dark in [false, true] {
            for palette in palettes {
                let theme = WorkbenchTheme::with_accent(dark, palette);
                let (on_track, on_thumb) = theme.switch_colors(true, false);
                let on_ratio = wcag_contrast(on_thumb, on_track);
                assert!(
                    on_ratio >= 3.2,
                    "switch ON thumb contrast too low (dark={dark}, palette={palette:?}): {on_ratio:.2}"
                );
                let (off_track, off_thumb) = theme.switch_colors(false, false);
                let off_ratio = wcag_contrast(off_thumb, off_track);
                assert!(
                    off_ratio >= 1.8,
                    "switch OFF thumb contrast too low (dark={dark}, palette={palette:?}): {off_ratio:.2}"
                );
            }
        }
    }

    #[test]
    fn tab_chrome_meets_wcag_and_surface_separation_across_all_palettes() {
        let palettes = [
            AccentPalette::Indigo,
            AccentPalette::Amber,
            AccentPalette::Coral,
            AccentPalette::Violet,
            AccentPalette::Cyan,
            AccentPalette::Graphite,
        ];
        let to_srgb = |x: f32| {
            let c = x.clamp(0.0, 1.0);
            if c <= 0.003_130_8 {
                12.92 * c
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            }
        };
        let srgb_dist = |a: Color, b: Color| {
            let dr = to_srgb(a.r) - to_srgb(b.r);
            let dg = to_srgb(a.g) - to_srgb(b.g);
            let db = to_srgb(a.b) - to_srgb(b.b);
            (dr * dr + dg * dg + db * db).sqrt()
        };
        for dark in [false, true] {
            for palette in palettes {
                let theme = WorkbenchTheme::with_accent(dark, palette);
                let tray = theme.titlebar_bg();
                let active = theme.tab_chrome(true);
                let inactive = theme.tab_chrome(false);

                let active_bg = composite_over(active.fill, tray);
                let inactive_bg = composite_over(inactive.fill, tray);
                let active_fg = composite_over(active.label, active_bg);
                let inactive_fg = composite_over(inactive.label, inactive_bg);

                let active_ratio = wcag_contrast(active_fg, active_bg);
                let inactive_ratio = wcag_contrast(inactive_fg, inactive_bg);
                assert!(
                    active_ratio >= 6.0,
                    "active tab contrast (dark={dark}, {palette:?}) {active_ratio:.2} < 6.0"
                );
                assert!(
                    inactive_ratio >= 4.5,
                    "inactive tab contrast (dark={dark}, {palette:?}) {inactive_ratio:.2} < 4.5"
                );
                assert!(
                    srgb_dist(active_bg, tray) >= 0.11,
                    "active tab fill must cleanly lift off titlebar tray (dark={dark}, {palette:?})"
                );
                assert!(
                    srgb_dist(inactive_bg, tray) >= 0.045,
                    "inactive tab fill must gently separate from titlebar tray (dark={dark}, {palette:?})"
                );
                assert!(
                    srgb_dist(active_bg, inactive_bg) >= 0.075,
                    "active tab must clearly distinguish from inactive tab by lightness alone (dark={dark}, {palette:?})"
                );
                // Strictly monotonic lightness elevation: tray < inactive < active in both themes.
                let lum = |c: Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
                assert!(lum(tray) < lum(inactive_bg));
                assert!(lum(inactive_bg) < lum(active_bg));
            }
        }
    }

    #[test]
    fn kit_and_mermaid_styles_derive_cleanly_for_both_modes() {
        for dark in [false, true] {
            let theme = WorkbenchTheme::new(dark).with_typography(TypographySettings::default());
            let kit = theme.kit();
            assert_eq!(kit.c.bg_base, theme.canvas);
            assert_eq!(kit.c.bg_accent, theme.accent);
            let mermaid = theme.mermaid_style(640.0);
            assert_eq!(mermaid.surface, theme.paper);
            assert!(theme.heading_style(1).size > theme.heading_style(2).size);
            assert!(theme.heading_style(2).size > theme.body.size);
        }
    }

    #[test]
    fn parse_hex_color_rejects_multibyte_utf8_without_panicking() {
        assert_eq!(parse_hex_color("#中"), None);
        assert_eq!(parse_hex_color("#中文"), None);
        assert_eq!(parse_hex_color("#a中"), None);
        assert!(parse_hex_color("#f0a").is_some());
        assert!(parse_hex_color("#ff00aa").is_some());
    }

    #[test]
    fn cjk_punctuation_span_styles_protects_parentheses_after_bold_and_skips_mono() {
        let sample = "主体称为**智能体**（Agent），合称为`foo（bar）`与**环境**（Environment）。";
        let code_start = sample.find("foo（bar）").expect("code start");
        let code_end = code_start + "foo（bar）".len();
        let spans = vec![
            rune::Span::new(12, 25).weight(680.0),
            rune::Span::new(code_start, code_end).mono(),
        ];
        let styles = super::cjk_punctuation_span_styles(sample, &spans, None);
        assert_eq!(
            styles.len(),
            4,
            "expected 4 fullwidth punctuation clusters outside inline code (`（`, `），`, `（`, `）。`)"
        );
    }
}
