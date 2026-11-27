//! Semantic Source-mode colours. The cached Markdown classes and code scopes
//! contain no colours, so changing themes only changes this lookup layer.

use gpui::Hsla;

use super::Palette;

/// Colours of Markdown tokens and grammar-independent Tree-sitter scopes.
#[derive(Clone, Debug, PartialEq)]
pub struct SyntaxTheme {
    /// Heading text.
    pub heading: Hsla,
    /// List, quote, task, callout and info-string markers.
    pub marker: Hsla,
    /// Delimiters and fences.
    pub delimiter: Hsla,
    /// Code content without a Tree-sitter scope.
    pub code: Hsla,
    /// Mathematical source.
    pub math: Hsla,
    /// Link and image destinations.
    pub link_target: Hsla,
    /// Frontmatter content.
    pub frontmatter: Hsla,
    /// Table content.
    pub table: Hsla,
    /// Raw HTML.
    pub html: Hsla,
    /// Language keywords.
    pub keyword: Hsla,
    /// String literals.
    pub string: Hsla,
    /// Numeric and boolean literals.
    pub number: Hsla,
    /// Comments.
    pub comment: Hsla,
    /// Function names.
    pub function: Hsla,
    /// Types, modules and constructors.
    pub ty: Hsla,
    /// Variables and parameters.
    pub variable: Hsla,
    /// Fields and properties.
    pub property: Hsla,
    /// Operators.
    pub operator: Hsla,
    /// Language punctuation.
    pub punctuation: Hsla,
    /// Constants.
    pub constant: Hsla,
    /// Tags.
    pub tag: Hsla,
    /// Attributes.
    pub attribute: Hsla,
    /// Escape sequences.
    pub escape: Hsla,
    /// Embedded language content.
    pub embedded: Hsla,
}

impl SyntaxTheme {
    pub(crate) fn from_palette(palette: &Palette) -> Self {
        Self {
            heading: palette.blue,
            marker: palette.amber,
            delimiter: palette.readable_muted,
            code: palette.green,
            math: palette.purple,
            link_target: palette.cyan,
            frontmatter: palette.amber,
            table: palette.cyan,
            html: palette.red,
            keyword: palette.purple,
            string: palette.green,
            number: palette.amber,
            comment: palette.readable_muted,
            function: palette.blue,
            ty: palette.cyan,
            variable: palette.ink,
            property: palette.cyan,
            operator: palette.red,
            punctuation: palette.readable_muted,
            constant: palette.amber,
            tag: palette.red,
            attribute: palette.amber,
            escape: palette.purple,
            embedded: palette.accent,
        }
    }
}
