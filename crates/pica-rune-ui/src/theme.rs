//! Rune-native visual tokens, `rune-kit::Kit` derivation, syntax palette, and
//! `rune-mermaid` styling for the Pica workbench.
//!
//! All colors use perceptually uniform OKLCH/OKLCHA tokens so Rune's OKLab
//! interpolation transitions smoothly across Light/Dark theme previews and
//! hover/press states while maintaining WCAG 4.5:1 contrast for readable copy.

#[cfg(test)]
use pica_settings::TypographySettings;
use rune::{Color, El, Shadow, Spring, TextStyle, oklch, oklcha};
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
    #[allow(dead_code)]
    pub heading: Color,
    /// Link text and URL accent.
    pub link: Color,
    /// Inline / fenced code text.
    pub code: Color,
    /// Frontmatter key/value tint.
    #[allow(dead_code)]
    pub frontmatter: Color,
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
    /// Builds accessible syntax colors for `dark` or light surfaces.
    #[must_use]
    pub fn new(dark: bool) -> Self {
        if dark {
            Self {
                syntax_delimiter: oklch(0.62, 0.02, 165.0),
                heading: oklch(0.95, 0.012, 160.0),
                link: oklch(0.76, 0.11, 240.0),
                code: oklch(0.84, 0.09, 155.0),
                frontmatter: oklch(0.76, 0.06, 285.0),
                comment: oklch(0.64, 0.015, 165.0),
                keyword: oklch(0.76, 0.13, 305.0),
                string: oklch(0.79, 0.11, 145.0),
                number: oklch(0.81, 0.12, 65.0),
                ty: oklch(0.82, 0.11, 200.0),
                function: oklch(0.79, 0.11, 245.0),
                property: oklch(0.80, 0.09, 30.0),
                operator: oklch(0.75, 0.06, 220.0),
            }
        } else {
            Self {
                syntax_delimiter: oklch(0.54, 0.02, 165.0),
                heading: oklch(0.22, 0.02, 165.0),
                link: oklch(0.45, 0.13, 250.0),
                code: oklch(0.42, 0.10, 155.0),
                frontmatter: oklch(0.46, 0.09, 285.0),
                comment: oklch(0.52, 0.018, 165.0),
                keyword: oklch(0.46, 0.16, 305.0),
                string: oklch(0.44, 0.12, 145.0),
                number: oklch(0.48, 0.14, 55.0),
                ty: oklch(0.44, 0.12, 205.0),
                function: oklch(0.44, 0.14, 250.0),
                property: oklch(0.48, 0.12, 28.0),
                operator: oklch(0.46, 0.06, 220.0),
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
    /// Compact tab and control typography.
    pub ui: TextStyle,
    /// Small supporting copy, with enough leading to stay legible.
    pub detail: TextStyle,
    /// Raw Markdown editing; the mono face is structural, not decoration.
    pub source: TextStyle,
    /// Live body copy typography.
    pub body: TextStyle,
}

impl WorkbenchTheme {
    /// Resolves the restrained palette for the current system appearance.
    #[must_use]
    pub(crate) fn new(dark: bool) -> Self {
        let syntax = SyntaxColors::new(dark);
        if dark {
            Self {
                dark: true,
                canvas: oklch(0.172, 0.004, 175.0),
                paper: oklch(0.205, 0.004, 170.0),
                raised: oklch(0.246, 0.005, 170.0),
                sunken: oklch(0.184, 0.004, 172.0),
                ink: oklch(0.892, 0.005, 160.0),
                muted: oklch(0.615, 0.006, 165.0),
                // Opaque low-contrast hairline: avoids linear-light sRGB alpha blowup on dark GPU surfaces.
                rule: oklch(0.258, 0.004, 170.0),
                hover: oklcha(0.62, 0.005, 170.0, 0.055),
                active_tab: oklcha(0.65, 0.006, 170.0, 0.088),
                accent: oklch(0.73, 0.092, 158.0),
                selection: oklch(0.52, 0.085, 235.0).alpha(0.48),
                find_match: oklch(0.68, 0.12, 85.0).alpha(0.30),
                find_active: oklch(0.74, 0.14, 70.0).alpha(0.54),
                agent_highlight: oklch(0.68, 0.11, 153.0).alpha(0.20),
                preedit: oklch(0.78, 0.09, 190.0),
                error: oklch(0.74, 0.115, 28.0),
                warning: oklch(0.79, 0.115, 80.0),
                info: oklch(0.74, 0.10, 240.0),
                saved: oklch(0.73, 0.092, 158.0),
                syntax,
                title: TextStyle::new(23.0, 520.0).lh(31.0),
                ui: TextStyle::new(13.0, 460.0).lh(19.0),
                detail: TextStyle::new(12.0, 420.0).lh(17.0),
                source: TextStyle::new(14.0, 400.0).lh(23.0).mono(),
                body: TextStyle::new(16.0, 400.0).lh(28.0),
            }
        } else {
            Self {
                dark: false,
                canvas: oklch(0.958, 0.003, 160.0),
                paper: oklch(0.992, 0.002, 155.0),
                raised: oklch(0.998, 0.001, 155.0),
                sunken: oklch(0.948, 0.003, 160.0),
                ink: oklch(0.242, 0.010, 165.0),
                muted: oklch(0.515, 0.009, 165.0),
                rule: oklch(0.892, 0.004, 165.0),
                hover: oklcha(0.25, 0.010, 165.0, 0.042),
                active_tab: oklcha(0.25, 0.010, 165.0, 0.068),
                accent: oklch(0.45, 0.092, 156.0),
                selection: oklch(0.73, 0.095, 235.0).alpha(0.42),
                find_match: oklch(0.84, 0.13, 90.0).alpha(0.42),
                find_active: oklch(0.76, 0.15, 65.0).alpha(0.60),
                agent_highlight: oklch(0.74, 0.10, 153.0).alpha(0.20),
                preedit: oklch(0.44, 0.09, 210.0),
                error: oklch(0.47, 0.125, 28.0),
                warning: oklch(0.52, 0.13, 72.0),
                info: oklch(0.46, 0.12, 245.0),
                saved: oklch(0.45, 0.092, 156.0),
                syntax,
                title: TextStyle::new(23.0, 520.0).lh(31.0),
                ui: TextStyle::new(13.0, 460.0).lh(19.0),
                detail: TextStyle::new(12.0, 420.0).lh(17.0),
                source: TextStyle::new(14.0, 400.0).lh(23.0).mono(),
                body: TextStyle::new(16.0, 400.0).lh(28.0),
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
            oklch(0.236, 0.004, 170.0)
        } else {
            oklch(0.918, 0.003, 165.0)
        };
        kit.c.border_strong = if self.dark {
            oklch(0.320, 0.005, 170.0)
        } else {
            oklch(0.820, 0.006, 165.0)
        };
        kit.c.hover = self.hover;
        kit.c.bg_accent = self.accent;
        kit.c.text_accent = self.accent;
        kit.c.border_focus = self.accent;
        // Brand primary / contrast buttons use Pica's emerald accent instead of stark white in dark mode.
        let on_accent = if self.dark {
            oklch(0.16, 0.02, 160.0)
        } else {
            oklch(0.99, 0.004, 155.0)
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
        style.max_width = max_width.max(240.0);
        style
    }

    /// Derives a `rune-kit::diff::DiffLook` matched to this theme.
    #[must_use]
    pub(crate) fn diff_look(self) -> DiffLook {
        DiffLook::from_kit(&self.kit())
    }
}

/// Applies Rune's frosted glass backdrop blur, translucent elevation surface,
/// crisp border, and soft Gaussian shadow to floating overlays (command palette,
/// quick open, popovers, dialogs).
#[must_use]
pub(crate) fn frosted_surface(element: El, theme: WorkbenchTheme, radius: f32) -> El {
    let tint = theme.raised.alpha(if theme.dark { 0.88 } else { 0.92 });
    element
        .backdrop_blur(14.0)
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

/// A thin, bright keyboard focus indicator against either paper tone.
#[must_use]
pub(crate) fn focus_color(theme: WorkbenchTheme) -> Color {
    theme.accent
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
