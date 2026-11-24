//! The span-based lossless lexer.
//!
//! The lexer only classifies runs of characters; it never guesses at syntax,
//! never copies text and never produces diagnostics. Every token is at least
//! one byte long and ends on a UTF-8 character boundary, so concatenating the
//! token texts reproduces the input exactly. See
//! `docs/markdown-frontend.zh-CN.md` §4.

use crate::green::GreenToken;
use crate::syntax_kind::TokenKind;

/// How a character is grouped into tokens.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    /// Consecutive characters of this class merge into one token.
    Run(TokenKind),
    /// Each character is a token of its own.
    Single(TokenKind),
}

/// Classifies a character that is not a line ending.
fn classify(c: char) -> Class {
    match c {
        '#' => Class::Run(TokenKind::HashRun),
        '*' => Class::Run(TokenKind::AsteriskRun),
        '_' => Class::Run(TokenKind::UnderscoreRun),
        '`' => Class::Run(TokenKind::BacktickRun),
        '~' => Class::Run(TokenKind::TildeRun),
        '$' => Class::Run(TokenKind::DollarRun),
        '-' => Class::Run(TokenKind::HyphenRun),
        '=' => Class::Run(TokenKind::EqualsRun),
        '\\' => Class::Single(TokenKind::Backslash),
        '^' => Class::Single(TokenKind::Caret),
        '>' => Class::Single(TokenKind::GreaterThan),
        '<' => Class::Single(TokenKind::LessThan),
        '[' => Class::Single(TokenKind::OpenBracket),
        ']' => Class::Single(TokenKind::CloseBracket),
        '(' => Class::Single(TokenKind::OpenParen),
        ')' => Class::Single(TokenKind::CloseParen),
        '!' => Class::Single(TokenKind::Bang),
        '|' => Class::Single(TokenKind::Pipe),
        '+' => Class::Single(TokenKind::Plus),
        '.' => Class::Single(TokenKind::Period),
        ':' => Class::Single(TokenKind::Colon),
        '"' | '\'' => Class::Single(TokenKind::Quote),
        '&' => Class::Single(TokenKind::Ampersand),
        ';' => Class::Single(TokenKind::Semicolon),
        c if c.is_ascii_punctuation() => Class::Single(TokenKind::OtherPunct),
        c if c.is_whitespace() => Class::Run(TokenKind::Whitespace),
        _ => Class::Run(TokenKind::Text),
    }
}

/// Returns `true` when `kind` is a run kind whose every character is `c`.
fn run_char(kind: TokenKind) -> Option<char> {
    match kind {
        TokenKind::HashRun => Some('#'),
        TokenKind::AsteriskRun => Some('*'),
        TokenKind::UnderscoreRun => Some('_'),
        TokenKind::BacktickRun => Some('`'),
        TokenKind::TildeRun => Some('~'),
        TokenKind::DollarRun => Some('$'),
        TokenKind::HyphenRun => Some('-'),
        TokenKind::EqualsRun => Some('='),
        _ => None,
    }
}

/// Splits `text` into lossless tokens.
///
/// This is the only tokenizer in the crate: the block parser lexes every byte
/// range it assigns to a node with it, so any consumer that needs to re-lex a
/// piece of source text gets exactly the same tokens.
#[must_use]
pub fn tokenize(text: &str) -> Tokens<'_> {
    Tokens { rest: text }
}

/// The iterator returned by [`tokenize`].
#[derive(Clone, Debug)]
pub struct Tokens<'a> {
    rest: &'a str,
}

impl Iterator for Tokens<'_> {
    type Item = GreenToken;

    fn next(&mut self) -> Option<GreenToken> {
        let mut chars = self.rest.char_indices();
        let (_, first) = chars.next()?;
        let (kind, len) = match first {
            '\n' => (TokenKind::LineEnding, 1),
            '\r' => {
                let len = if self.rest.as_bytes().get(1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
                (TokenKind::LineEnding, len)
            }
            _ => match classify(first) {
                Class::Single(kind) => (kind, first.len_utf8()),
                Class::Run(kind) => {
                    let same_char = run_char(kind);
                    let mut end = self.rest.len();
                    for (index, c) in chars {
                        let continues = match same_char {
                            Some(expected) => c == expected,
                            None => c != '\n' && c != '\r' && classify(c) == Class::Run(kind),
                        };
                        // A token length is a `u32`; split pathological runs.
                        if !continues || index + c.len_utf8() > u32::MAX as usize {
                            end = index;
                            break;
                        }
                    }
                    (kind, end)
                }
            },
        };
        let (_, rest) = self.rest.split_at_checked(len)?;
        self.rest = rest;
        Some(GreenToken::new(
            kind,
            u32::try_from(len).unwrap_or(u32::MAX),
        ))
    }
}

/// Returns `true` when `text` is a valid spelling of a token of `kind`.
///
/// This is the lexer's own consistency rule, exposed so tests and tools can
/// check any tree: every leaf's text must satisfy it.
#[must_use]
pub fn token_text_matches(kind: TokenKind, text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    match kind {
        TokenKind::LineEnding => matches!(text, "\n" | "\r" | "\r\n"),
        TokenKind::ByteOrderMark => text == "\u{feff}",
        TokenKind::Whitespace | TokenKind::Text => text
            .chars()
            .all(|c| c != '\n' && c != '\r' && classify(c) == Class::Run(kind)),
        _ => {
            if let Some(expected) = run_char(kind) {
                return text.chars().all(|c| c == expected);
            }
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => c != '\n' && c != '\r' && classify(c) == Class::Single(kind),
                _ => false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex(text: &str) -> Vec<(TokenKind, &str)> {
        let mut offset = 0;
        tokenize(text)
            .map(|token| {
                let len = token.len as usize;
                let piece = &text[offset..offset + len];
                offset += len;
                (token.kind, piece)
            })
            .collect()
    }

    #[test]
    fn runs_merge_and_singles_split() {
        use TokenKind::*;
        assert_eq!(
            lex("## a**b__``~~$$--== [x](y)!|+.:\"';&%"),
            vec![
                (HashRun, "##"),
                (Whitespace, " "),
                (Text, "a"),
                (AsteriskRun, "**"),
                (Text, "b"),
                (UnderscoreRun, "__"),
                (BacktickRun, "``"),
                (TildeRun, "~~"),
                (DollarRun, "$$"),
                (HyphenRun, "--"),
                (EqualsRun, "=="),
                (Whitespace, " "),
                (OpenBracket, "["),
                (Text, "x"),
                (CloseBracket, "]"),
                (OpenParen, "("),
                (Text, "y"),
                (CloseParen, ")"),
                (Bang, "!"),
                (Pipe, "|"),
                (Plus, "+"),
                (Period, "."),
                (Colon, ":"),
                (Quote, "\""),
                (Quote, "'"),
                (Semicolon, ";"),
                (Ampersand, "&"),
                (OtherPunct, "%"),
            ]
        );
    }

    #[test]
    fn line_endings_are_single_tokens() {
        use TokenKind::*;
        assert_eq!(
            lex("a\r\nb\rc\n\r"),
            vec![
                (Text, "a"),
                (LineEnding, "\r\n"),
                (Text, "b"),
                (LineEnding, "\r"),
                (Text, "c"),
                (LineEnding, "\n"),
                (LineEnding, "\r"),
            ]
        );
    }

    #[test]
    fn unicode_text_and_whitespace_stay_whole() {
        use TokenKind::*;
        assert_eq!(
            lex("中文🙂e\u{301}\u{3000}\t x"),
            vec![
                (Text, "中文🙂e\u{301}"),
                (Whitespace, "\u{3000}\t "),
                (Text, "x")
            ]
        );
        for (kind, piece) in lex("中文🙂e\u{301}\u{3000}\t x\r\n") {
            assert!(token_text_matches(kind, piece), "{kind:?} {piece:?}");
        }
    }

    #[test]
    fn consistency_rule_rejects_mismatches() {
        assert!(!token_text_matches(TokenKind::Text, "a b"));
        assert!(!token_text_matches(TokenKind::HashRun, "#*"));
        assert!(!token_text_matches(TokenKind::Pipe, "||"));
        assert!(!token_text_matches(TokenKind::LineEnding, "\n\n"));
        assert!(!token_text_matches(TokenKind::Whitespace, ""));
        assert!(token_text_matches(TokenKind::ByteOrderMark, "\u{feff}"));
    }
}
