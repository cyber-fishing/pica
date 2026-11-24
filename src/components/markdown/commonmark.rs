//! CommonMark 0.31.2 parser built on the lossless Markdown lexer.
//!
//! This standard dialect deliberately excludes GFM and Pica extensions.
//! It will produce a source-preserving CST before replacing the editor's
//! approximate token annotation parser.

#![allow(dead_code)]

use unicode_general_category::{GeneralCategory, get_general_category};

mod block;
mod entities;
mod inline;
mod native;
#[cfg(test)]
mod test_html;

#[cfg(test)]
pub(crate) use native::{NativeBlockDocument, to_native_document};

#[cfg(test)]
pub(crate) fn render_commonmark_html_for_test(
    source: &str,
    document: &CommonMarkDocument,
) -> String {
    test_html::render(source, document)
}

use super::syntax::SyntaxAnalysis;

pub(crate) const COMMONMARK_VERSION: &str = "0.31.2";

/// Source-preserving CommonMark block and inline nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CommonMarkNodeKind {
    Document,
    BlockQuote,
    List {
        ordered: bool,
        start: u64,
        tight: bool,
    },
    ListItem,
    Paragraph,
    BlankLine,
    Heading {
        level: u8,
    },
    ThematicBreak,
    IndentedCodeBlock,
    FencedCodeBlock,
    HtmlBlock,
    LinkReferenceDefinition {
        label: super::syntax::SourceSpan,
        destination: super::syntax::SourceSpan,
        title: Option<super::syntax::SourceSpan>,
    },
    Text,
    VirtualSpaces(usize),
    Entity(String),
    CodeSpan,
    Emphasis,
    Strong,
    Link(CommonMarkLinkData),
    Image(CommonMarkLinkData),
    Autolink,
    RawHtml,
    HardBreak,
    SoftBreak,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CommonMarkLinkData {
    pub(crate) destination: super::syntax::SourceSpan,
    pub(crate) title: Option<super::syntax::SourceSpan>,
    pub(crate) reference: Option<super::syntax::SourceSpan>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CommonMarkReference {
    pub(crate) destination: super::syntax::SourceSpan,
    pub(crate) title: Option<super::syntax::SourceSpan>,
}

/// A CST node owns the original source range and ordered child nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CommonMarkNode {
    pub(crate) kind: CommonMarkNodeKind,
    pub(crate) span: super::syntax::SourceSpan,
    pub(crate) children: Vec<CommonMarkNode>,
    /// Fenced-code info string or future node-specific source metadata.
    pub(crate) info: Option<super::syntax::SourceSpan>,
}

/// Standard-parser output is separate from editor diagnostics and extensions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CommonMarkDocument {
    pub(crate) root: CommonMarkNode,
    pub(crate) analysis: SyntaxAnalysis,
}

/// Unicode character categories used by CommonMark delimiter-run rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DelimiterCharacterClass {
    Whitespace,
    Punctuation,
    Other,
}

impl DelimiterCharacterClass {
    fn from_char(ch: char) -> Self {
        if ch.is_whitespace() {
            return Self::Whitespace;
        }
        if matches!(
            get_general_category(ch),
            GeneralCategory::ConnectorPunctuation
                | GeneralCategory::DashPunctuation
                | GeneralCategory::OpenPunctuation
                | GeneralCategory::ClosePunctuation
                | GeneralCategory::InitialPunctuation
                | GeneralCategory::FinalPunctuation
                | GeneralCategory::OtherPunctuation
                | GeneralCategory::MathSymbol
                | GeneralCategory::CurrencySymbol
                | GeneralCategory::ModifierSymbol
                | GeneralCategory::OtherSymbol
        ) {
            Self::Punctuation
        } else {
            Self::Other
        }
    }
}

/// Computes whether a delimiter run can open and close emphasis.
fn delimiter_flanking(
    previous: DelimiterCharacterClass,
    next: DelimiterCharacterClass,
) -> (bool, bool) {
    let left_flanking = next != DelimiterCharacterClass::Whitespace
        && (next != DelimiterCharacterClass::Punctuation
            || matches!(
                previous,
                DelimiterCharacterClass::Whitespace | DelimiterCharacterClass::Punctuation
            ));
    let right_flanking = previous != DelimiterCharacterClass::Whitespace
        && (previous != DelimiterCharacterClass::Punctuation
            || matches!(
                next,
                DelimiterCharacterClass::Whitespace | DelimiterCharacterClass::Punctuation
            ));
    (left_flanking, right_flanking)
}

fn decode_backslash_escapes_and_entities(text: &str) -> String {
    let mut unescaped = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(ch) = characters.next() {
        if ch == '\\'
            && characters
                .peek()
                .is_some_and(|next| next.is_ascii_punctuation())
        {
            unescaped.push(characters.next().expect("peeked character must exist"));
        } else {
            unescaped.push(ch);
        }
    }
    entities::decode(&unescaped)
}

/// The lexer remains lossless while the standard parser derives a CST.
pub(crate) struct CommonMarkParser;

impl CommonMarkParser {
    pub(crate) fn parse(source: &str) -> CommonMarkDocument {
        let tokens = super::syntax::lex(source);
        block::parse_document(source, &tokens)
    }
}

#[cfg(test)]
mod tests {
    use super::{DelimiterCharacterClass as Class, delimiter_flanking};
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct SpecExample {
        section: String,
        markdown: String,
    }

    fn spec_examples() -> Vec<SpecExample> {
        serde_json::from_str(include_str!(
            "../../../tests/fixtures/commonmark-0.31.2/spec.json"
        ))
        .expect("CommonMark spec JSON should be valid")
    }

    #[test]
    fn delimiter_runs_follow_commonmark_flanking_rules() {
        assert_eq!(delimiter_flanking(Class::Other, Class::Other), (true, true));
        assert_eq!(
            delimiter_flanking(Class::Other, Class::Whitespace),
            (false, true)
        );
        assert_eq!(
            delimiter_flanking(Class::Whitespace, Class::Other),
            (true, false)
        );
        assert_eq!(
            delimiter_flanking(Class::Whitespace, Class::Punctuation),
            (true, false)
        );
        assert_eq!(
            delimiter_flanking(Class::Punctuation, Class::Punctuation),
            (true, true)
        );
        assert_eq!(
            delimiter_flanking(Class::Other, Class::Punctuation),
            (false, true)
        );
    }

    #[test]
    fn standard_parser_starts_with_a_lossless_document() {
        let source = "# Heading\n\n*text*\n";
        let document = super::CommonMarkParser::parse(source);
        assert_eq!(document.root.span.range(), 0..source.len());
        let reconstructed = document
            .analysis
            .tokens
            .iter()
            .map(|token| &source[token.span.range()])
            .collect::<String>();
        assert_eq!(reconstructed, source);
    }

    #[test]
    fn unicode_categories_drive_delimiter_classification() {
        assert_eq!(Class::from_char('。'), Class::Punctuation);
        assert_eq!(Class::from_char('$'), Class::Punctuation);
        assert_eq!(Class::from_char('中'), Class::Other);
        assert_eq!(Class::from_char('\u{3000}'), Class::Whitespace);
    }

    #[test]
    fn all_commonmark_examples_pass_through_lossless_lexing() {
        let examples = spec_examples();
        assert_eq!(examples.len(), 652);
        for example in examples {
            let document = super::CommonMarkParser::parse(&example.markdown);
            let reconstructed = document
                .analysis
                .tokens
                .iter()
                .map(|token| &example.markdown[token.span.range()])
                .collect::<String>();
            assert_eq!(
                reconstructed, example.markdown,
                "section: {}",
                example.section
            );
        }
    }
}
