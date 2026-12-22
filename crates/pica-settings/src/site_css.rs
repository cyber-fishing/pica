//! The user's document styles as CSS, for pages published from their notes.
//!
//! Only what the user overrode is emitted. Nothing they typed is copied into
//! the output: colors are either validated hex literals or built-in values,
//! and every other value is a clamped number or a boolean.

use crate::{
    AccentPalette, BlockStyleOverride, InlineStyleOverride, Settings, TypographySettings,
    rose_oklch,
};

/// Prefix of every rule, repeated so it outranks the site themes.
const SCOPE: &str = ".pica-article.pica-article.pica-article";

/// A color that is safe to write into a style sheet.
#[derive(Clone)]
enum Paint {
    /// Valid in both color schemes (hex literal or CSS variable).
    Fixed(String),
    /// Follows the page's color scheme.
    Adaptive { light: String, dark: String },
}

impl Paint {
    fn palette(oklch: impl Fn(bool) -> (f32, f32, f32)) -> Self {
        let css = |dark| {
            let (l, c, h) = oklch(dark);
            format!("oklch({l} {c} {h})")
        };
        Self::Adaptive {
            light: css(false),
            dark: css(true),
        }
    }

    fn parse(raw: Option<&str>, accent: AccentPalette) -> Option<Self> {
        let s = raw?.trim();
        if let Some(hex) = s.strip_prefix('#') {
            let valid = matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit());
            return valid.then(|| Self::Fixed(s.to_owned()));
        }
        let token = s.to_ascii_lowercase();
        match token.as_str() {
            "ink" => Some(Self::Fixed("var(--ink)".to_owned())),
            "muted" => Some(Self::Fixed("var(--muted)".to_owned())),
            "accent" => Some(Self::palette(|dark| accent.oklch(dark))),
            "rose" => Some(Self::palette(rose_oklch)),
            "indigo" | "amber" | "coral" | "violet" | "cyan" => {
                let palette = AccentPalette::from_slug(&token)?;
                Some(Self::palette(|dark| palette.oklch(dark)))
            }
            _ => None,
        }
    }
}

/// Declarations of one rule, in emission order.
#[derive(Default)]
struct Decls(String);

impl Decls {
    fn add(&mut self, property: &str, value: &str) {
        for part in [property, ": ", value, "; "] {
            self.0.push_str(part);
        }
    }

    /// Writes a value containing a color; adaptive colors get a plain
    /// fallback first for browsers without `light-dark()`.
    fn paint(&mut self, property: &str, paint: &Paint, value: impl Fn(&str) -> String) {
        match paint {
            Paint::Fixed(color) => self.add(property, &value(color)),
            Paint::Adaptive { light, dark } => {
                self.add(property, &value(light));
                self.add(property, &value(&format!("light-dark({light}, {dark})")));
            }
        }
    }

    fn color(&mut self, property: &str, paint: &Paint) {
        self.paint(property, paint, str::to_owned);
    }

    fn italic(&mut self, italic: Option<bool>) {
        if let Some(italic) = italic {
            self.add("font-style", if italic { "italic" } else { "normal" });
        }
    }

    fn weight(&mut self, weight: Option<u16>) {
        if let Some(weight) = weight {
            self.add("font-weight", &weight.clamp(300, 800).to_string());
        }
    }

    /// Appends `selector { ... }` to `out`, with every part of the selector
    /// list scoped to the article. Writes nothing without declarations.
    fn rule(&self, out: &mut String, selectors: &[&str]) {
        if self.0.is_empty() {
            return;
        }
        for (index, selector) in selectors.iter().enumerate() {
            if index > 0 {
                out.push_str(", ");
            }
            out.push_str(SCOPE);
            if !selector.is_empty() {
                out.push(' ');
                out.push_str(selector);
            }
        }
        out.push_str(" { ");
        out.push_str(&self.0);
        out.push_str("}\n");
    }
}

fn clamped(value: Option<f32>, min: f32, max: f32) -> Option<f32> {
    value.filter(|v| v.is_finite()).map(|v| v.clamp(min, max))
}

fn mix(color: &str, percent: u8) -> String {
    format!("color-mix(in srgb, {color} {percent}%, transparent)")
}

fn inline_rule(
    out: &mut String,
    selectors: &[&str],
    style: &InlineStyleOverride,
    accent: AccentPalette,
    struck: bool,
) {
    let mut d = Decls::default();
    if let Some(color) = Paint::parse(style.color.as_deref(), accent) {
        d.color("color", &color);
    }
    let radius = clamped(style.radius, 0.0, 8.0);
    if let Some(background) = Paint::parse(style.background.as_deref(), accent) {
        d.paint("background", &background, |c| mix(c, 12));
        d.add("padding", "0.08em 0.28em");
        d.add("border-radius", &format!("{}px", radius.unwrap_or(3.0)));
    } else if let Some(radius) = radius {
        d.add("border-radius", &format!("{radius}px"));
    }
    if let Some(scale) = clamped(style.font_scale, 0.75, 1.25) {
        d.add("font-size", &format!("{scale}em"));
    }
    d.weight(style.weight);
    d.italic(style.italic);
    if let Some(underline) = style.underline {
        let line = match (underline, struck) {
            (true, true) => "underline line-through",
            (true, false) => "underline",
            (false, true) => "line-through",
            (false, false) => "none",
        };
        d.add("text-decoration-line", line);
    }
    d.rule(out, selectors);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    Heading,
    Paragraph,
    Quote,
    Callout,
    Code,
    Table,
    Math,
    Break,
}

impl Block {
    /// The app's `(padding_x, padding_y)` when the user sets none.
    const fn padding(self) -> (f32, f32) {
        match self {
            Self::Heading | Self::Paragraph | Self::Break => (0.0, 0.0),
            Self::Quote => (16.0, 2.0),
            Self::Callout | Self::Code => (16.0, 12.0),
            Self::Table => (14.0, 9.0),
            Self::Math => (12.0, 12.0),
        }
    }
}

struct Sheet<'a> {
    out: String,
    accent: AccentPalette,
    typography: &'a TypographySettings,
    has_margin_top: bool,
}

impl Sheet<'_> {
    fn block(&mut self, kind: Block, selectors: &[&str], style: &BlockStyleOverride) {
        if style.is_empty() {
            return;
        }
        let parse = |raw: &Option<String>| Paint::parse(raw.as_deref(), self.accent);
        let color = parse(&style.color);
        let background = parse(&style.background);
        let accent = parse(&style.accent_color);
        let mut d = Decls::default();

        if kind == Block::Break {
            self.thematic_break(selectors, style, accent.or(color), d);
            return;
        }

        if kind == Block::Heading && (color.is_some() || background.is_some()) {
            // Gradient or glowing theme headings must not hide the chosen look.
            if color.is_none() {
                d.add("color", "var(--ink)");
            }
            d.add("background-image", "none");
            d.add("-webkit-text-fill-color", "currentcolor");
            d.add("text-shadow", "none");
        }
        if let Some(color) = &color {
            d.color("color", color);
        }
        if let Some(background) = &background {
            d.paint("background", background, |c| mix(c, 10));
        }
        if let Some(scale) = clamped(style.font_scale, 0.75, 2.50) {
            let base = clamped(Some(self.typography.font_size), 10.0, 32.0)
                .unwrap_or_else(|| TypographySettings::default().font_size);
            d.add("font-size", &format!("{}rem", scale * base / 16.0));
        }
        if let Some(height) = clamped(style.line_height, 1.15, 2.20) {
            d.add("line-height", &height.to_string());
        }
        d.weight(style.weight);
        d.italic(style.italic);
        if let Some(top) = clamped(style.margin_top, 0.0, 48.0) {
            self.has_margin_top = true;
            d.add("margin-top", &format!("{top}px"));
        }
        if let Some(bottom) = clamped(style.margin_bottom, 0.0, 48.0) {
            d.add("margin-bottom", &format!("{bottom}px"));
        }

        let left = clamped(style.border_left, 0.0, 6.0);
        let bottom = clamped(style.border_bottom, 0.0, 3.0);
        // The bar color, following the app's fallbacks.
        let bar = accent.clone().unwrap_or_else(|| {
            if kind != Block::Quote && left.is_some_and(|w| w > 0.0) {
                match &color {
                    Some(Paint::Fixed(c)) => Paint::Fixed(mix(c, 75)),
                    Some(Paint::Adaptive { light, dark }) => Paint::Adaptive {
                        light: mix(light, 75),
                        dark: mix(dark, 75),
                    },
                    None => Paint::Adaptive {
                        light: mix(&oklch_css(self.accent.oklch(false)), 75),
                        dark: mix(&oklch_css(self.accent.oklch(true)), 75),
                    },
                }
            } else {
                Paint::Fixed("var(--line)".to_owned())
            }
        });
        if let Some(width) = left {
            d.paint("border-left", &bar, |c| format!("{width}px solid {c}"));
        }
        if let Some(width) = bottom {
            d.paint("border-bottom", &bar, |c| format!("{width}px solid {c}"));
        }
        if left.is_none()
            && bottom.is_none()
            && let Some(accent) = &accent
        {
            d.color("border-color", accent);
        }

        // Padding, keeping text clear of card edges and accent bars.
        let (default_x, default_y) = kind.padding();
        let filled = background.is_some();
        let user_x = clamped(style.padding_x, 0.0, 36.0);
        let user_y = clamped(style.padding_y, 0.0, 28.0);
        let x = if filled {
            Some(user_x.unwrap_or(default_x).max(10.0))
        } else {
            user_x
        };
        let y = if filled {
            Some(user_y.unwrap_or(default_y).max(6.0))
        } else {
            user_y
        };
        let x_left = match left {
            Some(width) if width > 0.0 => Some(x.unwrap_or(default_x).max(width + 8.0)),
            _ => x,
        };
        let mut pad = Decls::default();
        for (property, value) in [
            ("padding-top", y),
            ("padding-right", x),
            ("padding-bottom", y),
            ("padding-left", x_left),
        ] {
            if let Some(value) = value {
                pad.add(property, &format!("{value}px"));
            }
        }
        // Table padding is cell padding in the app.
        if kind != Block::Table {
            d.0.push_str(&pad.0);
        }
        if let Some(radius) = clamped(style.radius, 0.0, 16.0) {
            d.add("border-radius", &format!("{radius}px"));
        }
        d.rule(&mut self.out, selectors);

        match kind {
            Block::Code => {
                let mut code = Decls::default();
                if let Some(color) = &color {
                    code.color("color", color);
                }
                if style.font_scale.is_some() {
                    // The block already carries the size; do not shrink twice.
                    code.add("font-size", "1em");
                }
                code.rule(&mut self.out, &["pre code"]);
            }
            Block::Table => {
                if let Some(accent) = &accent {
                    pad.color("border-color", accent);
                }
                pad.rule(&mut self.out, &["th", "td"]);
            }
            _ => {}
        }
    }

    /// Themes draw rules with borders or gradients, so replace both.
    fn thematic_break(
        &mut self,
        selectors: &[&str],
        style: &BlockStyleOverride,
        paint: Option<Paint>,
        mut d: Decls,
    ) {
        let width = clamped(style.border_bottom, 0.0, 3.0);
        if paint.is_some() || width.is_some() {
            let width = width.unwrap_or(1.0).max(1.0);
            let paint = paint.unwrap_or_else(|| Paint::Fixed("var(--line)".to_owned()));
            d.add("border", "0");
            d.add("height", "0");
            d.add("background", "none");
            d.paint("border-top", &paint, |c| format!("{width}px solid {c}"));
        }
        if let Some(top) = clamped(style.margin_top, 0.0, 48.0) {
            self.has_margin_top = true;
            d.add("margin-top", &format!("{top}px"));
        }
        if let Some(bottom) = clamped(style.margin_bottom, 0.0, 48.0) {
            d.add("margin-bottom", &format!("{bottom}px"));
        }
        d.rule(&mut self.out, selectors);
    }

    fn typography(&mut self) {
        let user = self.typography;
        let default = TypographySettings::default();
        let changed = |value: f32, default: f32, min: f32, max: f32| {
            clamped(Some(value), min, max).filter(|v| *v != default)
        };
        let mut article = Decls::default();
        if let Some(size) = changed(user.font_size, default.font_size, 10.0, 32.0) {
            article.add("font-size", &format!("{}rem", size / 16.0));
        }
        if let Some(height) = changed(user.line_height, default.line_height, 1.2, 2.2) {
            article.add("line-height", &height.to_string());
        }
        if let Some(spacing) = changed(user.letter_spacing, default.letter_spacing, 0.0, 4.0) {
            article.add("letter-spacing", &format!("{spacing}px"));
        }
        article.rule(&mut self.out, &[""]);
        if let Some(spacing) = changed(user.paragraph_spacing, default.paragraph_spacing, 0.0, 32.0)
        {
            let mut paragraph = Decls::default();
            paragraph.add("margin-bottom", &format!("{spacing}px"));
            paragraph.rule(&mut self.out, &["p"]);
        }
    }
}

fn oklch_css((l, c, h): (f32, f32, f32)) -> String {
    format!("oklch({l} {c} {h})")
}

impl Settings {
    /// CSS that gives a published page the styles chosen in Pica; empty when
    /// the user changed none.
    #[must_use]
    pub fn site_css(&self) -> String {
        let accent = self.appearance.accent;
        let mut sheet = Sheet {
            out: String::new(),
            accent,
            typography: &self.typography,
            has_margin_top: false,
        };
        sheet.typography();

        let s = &self.styles;
        for (selectors, style, struck) in [
            (&["strong"][..], &s.strong, false),
            (&["em"], &s.emphasis, false),
            (&[":not(pre) > code"], &s.inline_code, false),
            (&["a"], &s.link, false),
            (&["del"], &s.strikethrough, true),
            (&["mark", ".mark"], &s.highlight, false),
        ] {
            inline_rule(&mut sheet.out, selectors, style, accent, struck);
        }
        for (kind, selectors, style) in [
            (Block::Heading, &["h1"][..], &s.h1),
            (Block::Heading, &["h2"], &s.h2),
            (Block::Heading, &["h3"], &s.h3),
            (Block::Heading, &["h4", "h5", "h6"], &s.h4),
            (
                Block::Paragraph,
                &[
                    "p:not(blockquote p, .callout p)",
                    "li:not(blockquote li, .callout li)",
                ],
                &s.paragraph,
            ),
            (Block::Quote, &["blockquote"], &s.quote),
            (Block::Callout, &[".callout"], &s.callout),
            (Block::Code, &["pre"], &s.code_block),
            (Block::Table, &["table"], &s.table),
            (
                Block::Math,
                &[".math.display", "math[display=\"block\"]"],
                &s.math_block,
            ),
            (Block::Break, &["hr"], &s.thematic_break),
        ] {
            sheet.block(kind, selectors, style);
        }

        if sheet.has_margin_top {
            // The first block never gets space above it.
            let mut first = Decls::default();
            first.add("margin-top", "0");
            first.rule(&mut sheet.out, &["> :first-child:first-child:first-child"]);
        }
        sheet.out
    }
}

#[cfg(test)]
#[path = "site_css_tests.rs"]
mod tests;
