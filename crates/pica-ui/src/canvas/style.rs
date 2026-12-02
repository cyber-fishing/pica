//! What a run or a leaf looks like, decided without any gpui type, so the
//! rules are unit-testable. [`layout`](super::layout) turns the result into
//! fonts and colours with the theme.

use crate::highlight::CodeScope;
use pica_editor::{LeafKind, ProjectionPolicy, RunStyle, TokenClass};

/// How a block is presented: the Live WYSIWYG view or the raw source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Delimiters fold away; headings, lists and quotes are decorated.
    Live,
    /// Every byte is shown as stored, in the monospace font.
    Source,
}

impl Mode {
    /// The mode a projection policy is drawn in.
    #[must_use]
    pub fn of(policy: ProjectionPolicy) -> Self {
        match policy {
            ProjectionPolicy::LiveWysiwyg => Self::Live,
            ProjectionPolicy::RawSource => Self::Source,
        }
    }
}

/// Which theme colour a run uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorRole {
    /// Body text.
    Text,
    /// Revealed syntax and de-emphasised text.
    Muted,
    /// Links, images and footnote references.
    Link,
    /// A CST-derived Markdown token in Source mode.
    Token(TokenClass),
    /// A Tree-sitter code scope (Live and Source modes).
    Scope(CodeScope),
}

/// The resolved look of a styled run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResolvedStyle {
    /// Bold weight.
    pub bold: bool,
    /// Italic slant.
    pub italic: bool,
    /// Semibold weight (table headers), unless already bold.
    pub semibold: bool,
    /// Struck through.
    pub strike: bool,
    /// Underlined (links).
    pub underline: bool,
    /// Monospace font.
    pub mono: bool,
    /// Drawn on the inline code background.
    pub code_background: bool,
    /// The text colour.
    pub color: ColorRole,
}

/// Resolves the style of one run.
///
/// `leaf` is the look of the leaf the run is in: a monospace, bold or muted
/// leaf colours all its runs, and inline code on a leaf's own surface needs no
/// extra background.
#[must_use]
pub fn resolve_run(
    style: RunStyle,
    class: TokenClass,
    scope: Option<CodeScope>,
    linked: bool,
    leaf: &LeafStyle,
) -> ResolvedStyle {
    let syntax = style.contains(RunStyle::SYNTAX);
    let link =
        linked || style.intersects(RunStyle::LINK | RunStyle::IMAGE | RunStyle::FOOTNOTE_REF);
    let raw = style.intersects(RunStyle::CODE | RunStyle::MATH | RunStyle::HTML);
    let color = if leaf.token_colors {
        if let Some(scope) = scope {
            ColorRole::Scope(scope)
        } else if class == TokenClass::Text && (syntax || leaf.muted) {
            ColorRole::Muted
        } else {
            ColorRole::Token(class)
        }
    } else if syntax || style.contains(RunStyle::HTML) || leaf.muted {
        ColorRole::Muted
    } else if link {
        ColorRole::Link
    } else {
        ColorRole::Text
    };
    ResolvedStyle {
        bold: !syntax && (leaf.bold || style.contains(RunStyle::STRONG)),
        italic: !syntax && style.intersects(RunStyle::EMPHASIS | RunStyle::IMAGE),
        semibold: !syntax && leaf.semibold,
        strike: style.contains(RunStyle::STRIKETHROUGH),
        underline: link && !syntax && !style.contains(RunStyle::FOOTNOTE_REF),
        mono: leaf.mono || raw,
        code_background: style.contains(RunStyle::CODE) && leaf.surface.is_none(),
        color,
    }
}

/// The background surface a leaf is drawn on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Surface {
    /// Code, math, HTML and frontmatter.
    Code,
    /// A table.
    Table,
}

/// How big a leaf's text is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SizeRole {
    /// The base size.
    Body,
    /// A heading of the level.
    Heading(u8),
}

/// The leaf-wide look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeafStyle {
    /// The text size.
    pub size: SizeRole,
    /// Everything bold.
    pub bold: bool,
    /// Everything semibold.
    pub semibold: bool,
    /// Everything monospace.
    pub mono: bool,
    /// Everything muted.
    pub muted: bool,
    /// Resolve CST token and Tree-sitter scope colours.
    pub token_colors: bool,
    /// The surface behind the text, if any.
    pub surface: Option<Surface>,
}

/// The look of a leaf of `kind` in `mode`.
#[must_use]
pub fn leaf_style(kind: &LeafKind, mode: Mode) -> LeafStyle {
    let plain = LeafStyle {
        size: SizeRole::Body,
        bold: false,
        semibold: false,
        mono: false,
        muted: false,
        token_colors: false,
        surface: None,
    };
    if mode == Mode::Source {
        return LeafStyle {
            mono: true,
            token_colors: true,
            ..plain
        };
    }
    match kind {
        LeafKind::Heading { level } => LeafStyle {
            size: SizeRole::Heading(*level),
            bold: true,
            ..plain
        },
        LeafKind::CodeBlock { .. }
        | LeafKind::MathBlock
        | LeafKind::HtmlBlock
        | LeafKind::Frontmatter => LeafStyle {
            mono: true,
            surface: Some(Surface::Code),
            ..plain
        },
        LeafKind::Table => LeafStyle {
            mono: true,
            surface: Some(Surface::Table),
            ..plain
        },
        LeafKind::Definition => LeafStyle {
            muted: true,
            ..plain
        },
        LeafKind::CalloutTitle { .. } => LeafStyle {
            semibold: true,
            ..plain
        },
        LeafKind::Paragraph
        | LeafKind::ThematicBreak
        | LeafKind::Blank
        | LeafKind::ContainerLine => plain,
    }
}

/// The look of a cell of a rendered table: body text, semibold in the header.
#[must_use]
pub fn cell_style(header: bool) -> LeafStyle {
    LeafStyle {
        size: SizeRole::Body,
        bold: false,
        semibold: header,
        mono: false,
        muted: false,
        token_colors: false,
        surface: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body() -> LeafStyle {
        leaf_style(&LeafKind::Paragraph, Mode::Live)
    }

    fn resolve_plain(style: RunStyle, linked: bool, leaf: &LeafStyle) -> ResolvedStyle {
        resolve_run(style, TokenClass::Text, None, linked, leaf)
    }

    #[test]
    fn strong_emphasis_and_strike_combine() {
        let style = RunStyle::STRONG | RunStyle::EMPHASIS | RunStyle::STRIKETHROUGH;
        let resolved = resolve_plain(style, false, &body());
        assert!(resolved.bold && resolved.italic && resolved.strike);
        assert_eq!(resolved.color, ColorRole::Text);
    }

    #[test]
    fn syntax_runs_are_muted_and_never_bold() {
        let resolved = resolve_plain(RunStyle::SYNTAX | RunStyle::STRONG, false, &body());
        assert_eq!(resolved.color, ColorRole::Muted);
        assert!(!resolved.bold && !resolved.italic);
    }

    #[test]
    fn links_are_coloured_and_underlined() {
        let resolved = resolve_plain(RunStyle::LINK, true, &body());
        assert_eq!(resolved.color, ColorRole::Link);
        assert!(resolved.underline);
        let footnote = resolve_plain(RunStyle::FOOTNOTE_REF, false, &body());
        assert_eq!(footnote.color, ColorRole::Link);
        assert!(!footnote.underline);
    }

    #[test]
    fn inline_code_is_monospace_with_a_background_but_not_in_a_code_block() {
        let inline = resolve_plain(RunStyle::CODE, false, &body());
        assert!(inline.mono && inline.code_background);
        let block = leaf_style(&LeafKind::CodeBlock { language: None }, Mode::Live);
        let in_block = resolve_plain(RunStyle::CODE, false, &block);
        assert!(in_block.mono && !in_block.code_background);
    }

    #[test]
    fn headings_are_bold_and_sized() {
        let style = leaf_style(&LeafKind::Heading { level: 2 }, Mode::Live);
        assert_eq!(style.size, SizeRole::Heading(2));
        assert!(resolve_plain(RunStyle::empty(), false, &style).bold);
    }

    #[test]
    fn source_mode_is_monospace_with_semantic_token_colours() {
        for kind in [
            LeafKind::Heading { level: 1 },
            LeafKind::Table,
            LeafKind::Paragraph,
        ] {
            let style = leaf_style(&kind, Mode::Source);
            assert_eq!(style.size, SizeRole::Body);
            assert!(style.mono && !style.bold && style.surface.is_none());
            assert!(style.token_colors);
        }
        let source = leaf_style(&LeafKind::Paragraph, Mode::Source);
        for (class, expected) in [
            (TokenClass::Heading, TokenClass::Heading),
            (TokenClass::Marker, TokenClass::Marker),
            (TokenClass::Delimiter, TokenClass::Delimiter),
            (TokenClass::Code, TokenClass::Code),
            (TokenClass::Math, TokenClass::Math),
            (TokenClass::LinkTarget, TokenClass::LinkTarget),
            (TokenClass::Frontmatter, TokenClass::Frontmatter),
            (TokenClass::Table, TokenClass::Table),
        ] {
            assert_eq!(
                resolve_run(RunStyle::SYNTAX, class, None, false, &source).color,
                ColorRole::Token(expected)
            );
        }
        assert_eq!(
            resolve_run(
                RunStyle::CODE,
                TokenClass::Code,
                Some(CodeScope::Keyword),
                false,
                &source,
            )
            .color,
            ColorRole::Scope(CodeScope::Keyword)
        );
        assert_eq!(
            resolve_run(RunStyle::SYNTAX, TokenClass::Text, None, false, &source).color,
            ColorRole::Muted
        );
    }

    #[test]
    fn tables_and_math_use_a_surface() {
        assert_eq!(
            leaf_style(&LeafKind::Table, Mode::Live).surface,
            Some(Surface::Table)
        );
        assert_eq!(
            leaf_style(&LeafKind::MathBlock, Mode::Live).surface,
            Some(Surface::Code)
        );
        assert_eq!(leaf_style(&LeafKind::Paragraph, Mode::Live).surface, None);
    }

    #[test]
    fn header_cells_are_semibold_and_strong_wins() {
        let header = cell_style(true);
        assert!(resolve_plain(RunStyle::empty(), false, &header).semibold);
        assert!(!resolve_plain(RunStyle::empty(), false, &cell_style(false)).semibold);
        assert!(!resolve_plain(RunStyle::SYNTAX, false, &header).semibold);
    }

    #[test]
    fn mode_follows_the_policy() {
        assert_eq!(Mode::of(ProjectionPolicy::LiveWysiwyg), Mode::Live);
        assert_eq!(Mode::of(ProjectionPolicy::RawSource), Mode::Source);
    }
}
