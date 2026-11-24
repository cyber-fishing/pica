//! Lossless, source-oriented Markdown lexing, parsing, and diagnostics.
//!
//! The lexer classifies every Unicode scalar value without interpreting its
//! grammatical role. The parser starts with every token as text and promotes
//! only delimiters that participate in a recognized structure. Unmatched or
//! unsupported syntax therefore remains ordinary text without rewriting source.

use serde::Serialize;

/// Half-open UTF-8 byte range in the original Markdown source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SourceSpan {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

impl SourceSpan {
    pub(crate) fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub(crate) fn range(self) -> std::ops::Range<usize> {
        self.start..self.end
    }
}

/// Lexical classification of one character, before Markdown parsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LexTokenKind {
    Text,
    Whitespace,
    Newline,
    CarriageReturn,
    Backslash,
    Asterisk,
    Underscore,
    Backtick,
    Tilde,
    Dollar,
    OpenBracket,
    CloseBracket,
    OpenParen,
    CloseParen,
    Bang,
    Hash,
    Pipe,
    GreaterThan,
    LessThan,
    Plus,
    Hyphen,
    Period,
    Colon,
    Equals,
    Caret,
    OtherPunctuation,
}

/// One lossless lexer token. Every token contains exactly one character.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct LexToken {
    pub(crate) kind: LexTokenKind,
    pub(crate) span: SourceSpan,
}

/// Classifies every character in source order without discarding trivia.
pub(crate) fn lex(source: &str) -> Vec<LexToken> {
    source
        .char_indices()
        .map(|(start, ch)| {
            let kind = match ch {
                '\n' => LexTokenKind::Newline,
                '\r' => LexTokenKind::CarriageReturn,
                '\\' => LexTokenKind::Backslash,
                '*' => LexTokenKind::Asterisk,
                '_' => LexTokenKind::Underscore,
                '`' => LexTokenKind::Backtick,
                '~' => LexTokenKind::Tilde,
                '$' => LexTokenKind::Dollar,
                '[' => LexTokenKind::OpenBracket,
                ']' => LexTokenKind::CloseBracket,
                '(' => LexTokenKind::OpenParen,
                ')' => LexTokenKind::CloseParen,
                '!' => LexTokenKind::Bang,
                '#' => LexTokenKind::Hash,
                '|' => LexTokenKind::Pipe,
                '>' => LexTokenKind::GreaterThan,
                '<' => LexTokenKind::LessThan,
                '+' => LexTokenKind::Plus,
                '-' => LexTokenKind::Hyphen,
                '.' => LexTokenKind::Period,
                ':' => LexTokenKind::Colon,
                '=' => LexTokenKind::Equals,
                '^' => LexTokenKind::Caret,
                _ if ch.is_whitespace() => LexTokenKind::Whitespace,
                _ if ch.is_ascii_punctuation() => LexTokenKind::OtherPunctuation,
                _ => LexTokenKind::Text,
            };
            LexToken {
                kind,
                span: SourceSpan::new(start, start + ch.len_utf8()),
            }
        })
        .collect()
}

/// Theme-independent grammatical role assigned by the parser.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SyntaxClass {
    /// Plain text and unrecognized marker candidates.
    Text,
    /// Horizontal or Unicode whitespace outside a blank-line structure.
    Whitespace,
    /// A line terminator that belongs to the surrounding construct.
    LineEnding,
    /// A whitespace-only line, including its original line terminator.
    BlankLine,
    BlockMarker,
    Delimiter,
    CodeDelimiter,
    MathDelimiter,
    LinkDelimiter,
    TableDelimiter,
    Escape,
}

/// One parsed token with its exact original byte range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SyntaxToken {
    pub(crate) span: SourceSpan,
    pub(crate) class: SyntaxClass,
}

/// Stable machine-readable diagnostic identifiers for editors and AI tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum DiagnosticCode {
    #[serde(rename = "VMD001")]
    CodeFence,
    #[serde(rename = "VMD002")]
    MathBlock,
    #[serde(rename = "VMD003")]
    CodeSpan,
    #[serde(rename = "VMD004")]
    InlineMath,
}

/// Severity displayed by the editor's local language service.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DiagnosticSeverity {
    Warning,
    Error,
}

/// A parser diagnostic anchored to the original source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SyntaxDiagnostic {
    pub(crate) code: DiagnosticCode,
    pub(crate) span: SourceSpan,
    pub(crate) severity: DiagnosticSeverity,
    pub(crate) message: String,
    pub(crate) suggestion: String,
}

/// Shared lossless lexer/parser output consumed by highlighting and diagnostics.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct SyntaxAnalysis {
    pub(crate) tokens: Vec<SyntaxToken>,
    pub(crate) diagnostics: Vec<SyntaxDiagnostic>,
}

/// Explicit Pica extensions layered over the standard Markdown rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MarkdownExtensions {
    pub(crate) math: bool,
    pub(crate) mermaid: bool,
    pub(crate) footnotes: bool,
    pub(crate) superscript_subscript: bool,
}

impl Default for MarkdownExtensions {
    fn default() -> Self {
        Self {
            math: true,
            mermaid: true,
            footnotes: true,
            superscript_subscript: true,
        }
    }
}

/// Parsing behavior is separate from document import so strictness is lossless.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MarkdownDialect {
    pub(crate) strict_diagnostics: bool,
    pub(crate) extensions: MarkdownExtensions,
}

impl Default for MarkdownDialect {
    fn default() -> Self {
        Self {
            strict_diagnostics: true,
            extensions: MarkdownExtensions::default(),
        }
    }
}

/// Lossless lexer followed by a stateful block and inline token parser.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MarkdownParser {
    dialect: MarkdownDialect,
}

impl MarkdownParser {
    pub(crate) fn parse(self, source: &str) -> SyntaxAnalysis {
        let tokens = lex(source);
        TokenParser::new(source, &tokens, self.dialect).parse()
    }
}

#[derive(Clone, Copy)]
struct TokenLine {
    start: usize,
    /// End of line content, excluding CR/LF.
    end: usize,
    /// Start of the original CR, LF, or CRLF terminator.
    terminator_start: usize,
    /// End including the original line terminator.
    full_end: usize,
}

#[derive(Clone, Copy)]
struct OpenFence {
    marker: LexTokenKind,
    len: usize,
    token_start: usize,
    span: SourceSpan,
}

#[derive(Clone, Copy)]
struct OpenCodeSpan {
    token_start: usize,
    len: usize,
    span: SourceSpan,
}

#[derive(Clone, Copy)]
struct OpenEmphasis {
    kind: LexTokenKind,
    len: usize,
    token_start: usize,
}

struct TokenParser<'a> {
    source: &'a str,
    tokens: &'a [LexToken],
    classes: Vec<SyntaxClass>,
    diagnostics: Vec<SyntaxDiagnostic>,
    dialect: MarkdownDialect,
}

impl<'a> TokenParser<'a> {
    fn new(source: &'a str, tokens: &'a [LexToken], dialect: MarkdownDialect) -> Self {
        let classes = tokens
            .iter()
            .map(|token| match token.kind {
                LexTokenKind::Whitespace => SyntaxClass::Whitespace,
                _ => SyntaxClass::Text,
            })
            .collect();
        Self {
            source,
            tokens,
            classes,
            diagnostics: Vec::new(),
            dialect,
        }
    }

    fn parse(mut self) -> SyntaxAnalysis {
        let lines = token_lines(self.tokens);
        let mut fence: Option<OpenFence> = None;
        let mut math_block: Option<SourceSpan> = None;
        let mut code_span: Option<OpenCodeSpan> = None;

        for line in lines {
            self.mark(
                line.terminator_start,
                line.full_end,
                SyntaxClass::LineEnding,
            );
            let trimmed = self.trim_range(line.start, line.end);
            if trimmed.0 == trimmed.1 && fence.is_none() && math_block.is_none() {
                if let Some(open) = code_span.take()
                    && self.dialect.strict_diagnostics
                {
                    self.diagnostic(
                        DiagnosticCode::CodeSpan,
                        open.span,
                        DiagnosticSeverity::Warning,
                        "Unclosed inline code span before a blank line",
                        "Close the code span before the blank line",
                    );
                }
                self.mark(line.start, line.full_end, SyntaxClass::BlankLine);
                continue;
            }

            // A multiline code span owns the line until its exact delimiter run.
            if code_span.is_some() {
                self.parse_inline(line, line.start, false, &mut code_span);
                continue;
            }

            let content_start = self.parse_quote_prefixes(line);

            if let Some(open) = fence {
                if let Some((start, end)) = self.closing_fence(line, content_start, open) {
                    self.mark(start, end, SyntaxClass::CodeDelimiter);
                    fence = None;
                }
                continue;
            }

            if math_block.is_some() {
                if self.is_exact_delimiter(trimmed.0, trimmed.1, LexTokenKind::Dollar, 2) {
                    self.mark(trimmed.0, trimmed.1, SyntaxClass::MathDelimiter);
                    math_block = None;
                }
                continue;
            }

            if let Some(open) = self.opening_fence(line, content_start) {
                self.mark(
                    open.token_start,
                    open.token_start + open.len,
                    SyntaxClass::CodeDelimiter,
                );
                fence = Some(open);
                continue;
            }

            if self.dialect.extensions.math
                && self.is_exact_delimiter(trimmed.0, trimmed.1, LexTokenKind::Dollar, 2)
            {
                let span = self.span(trimmed.0, trimmed.1);
                self.mark(trimmed.0, trimmed.1, SyntaxClass::MathDelimiter);
                math_block = Some(span);
                continue;
            }

            if self.dialect.extensions.math
                && trimmed.1 > trimmed.0 + 4
                && self.is_exact_delimiter(trimmed.0, trimmed.0 + 2, LexTokenKind::Dollar, 2)
                && self.is_exact_delimiter(trimmed.1 - 2, trimmed.1, LexTokenKind::Dollar, 2)
            {
                self.mark(trimmed.0, trimmed.0 + 2, SyntaxClass::MathDelimiter);
                self.mark(trimmed.1 - 2, trimmed.1, SyntaxClass::MathDelimiter);
                continue;
            }

            let Some(inline_start) = self.parse_line_marker(line, content_start) else {
                continue;
            };
            let table_context = (trimmed.0 < trimmed.1)
                && (self.kind(trimmed.0) == LexTokenKind::Pipe
                    || self.kind(trimmed.1 - 1) == LexTokenKind::Pipe);
            self.parse_inline(line, inline_start, table_context, &mut code_span);
        }

        if self.dialect.strict_diagnostics {
            if let Some(open) = fence {
                self.diagnostic(
                    DiagnosticCode::CodeFence,
                    open.span,
                    DiagnosticSeverity::Error,
                    "Unclosed fenced code block",
                    "Add a closing fence using the same marker and at least the opening length",
                );
            }
            if let Some(span) = math_block {
                self.diagnostic(
                    DiagnosticCode::MathBlock,
                    span,
                    DiagnosticSeverity::Error,
                    "Unclosed display math block",
                    "Add a closing $$ on a subsequent line",
                );
            }
            if let Some(open) = code_span {
                self.diagnostic(
                    DiagnosticCode::CodeSpan,
                    open.span,
                    DiagnosticSeverity::Warning,
                    "Unclosed inline code span",
                    "Add a matching backtick delimiter",
                );
            }
        }

        let tokens = self
            .tokens
            .iter()
            .zip(self.classes)
            .map(|(token, class)| SyntaxToken {
                span: token.span,
                class,
            })
            .collect();
        SyntaxAnalysis {
            tokens,
            diagnostics: self.diagnostics,
        }
    }

    fn kind(&self, index: usize) -> LexTokenKind {
        self.tokens[index].kind
    }

    fn kind_at(&self, index: usize, end: usize) -> Option<LexTokenKind> {
        (index < end).then(|| self.kind(index))
    }

    fn text(&self, index: usize) -> &'a str {
        let span = self.tokens[index].span;
        &self.source[span.start..span.end]
    }

    fn span(&self, start: usize, end: usize) -> SourceSpan {
        SourceSpan::new(self.tokens[start].span.start, self.tokens[end - 1].span.end)
    }

    fn mark(&mut self, start: usize, end: usize, class: SyntaxClass) {
        for class_slot in &mut self.classes[start..end] {
            *class_slot = class;
        }
    }

    fn diagnostic(
        &mut self,
        code: DiagnosticCode,
        span: SourceSpan,
        severity: DiagnosticSeverity,
        message: &str,
        suggestion: &str,
    ) {
        self.diagnostics.push(SyntaxDiagnostic {
            code,
            span,
            severity,
            message: message.to_owned(),
            suggestion: suggestion.to_owned(),
        });
    }

    fn trim_range(&self, start: usize, end: usize) -> (usize, usize) {
        let mut trimmed_start = start;
        let mut trimmed_end = end;
        while trimmed_start < trimmed_end && self.kind(trimmed_start) == LexTokenKind::Whitespace {
            trimmed_start += 1;
        }
        while trimmed_end > trimmed_start && self.kind(trimmed_end - 1) == LexTokenKind::Whitespace
        {
            trimmed_end -= 1;
        }
        (trimmed_start, trimmed_end)
    }

    fn skip_up_to_three_spaces(&self, mut start: usize, end: usize) -> usize {
        let initial = start;
        while start < end && start - initial < 3 && self.text(start) == " " {
            start += 1;
        }
        start
    }

    fn skip_whitespace(&self, mut start: usize, end: usize) -> usize {
        while start < end && self.kind(start) == LexTokenKind::Whitespace {
            start += 1;
        }
        start
    }

    fn delimiter_run(&self, start: usize, end: usize, kind: LexTokenKind) -> usize {
        let mut cursor = start;
        while cursor < end && self.kind(cursor) == kind {
            cursor += 1;
        }
        cursor - start
    }

    fn is_exact_delimiter(&self, start: usize, end: usize, kind: LexTokenKind, len: usize) -> bool {
        end - start == len && self.delimiter_run(start, end, kind) == len
    }

    fn is_escaped(&self, index: usize, line_start: usize) -> bool {
        let mut cursor = index;
        let mut backslashes = 0;
        while cursor > line_start && self.kind(cursor - 1) == LexTokenKind::Backslash {
            backslashes += 1;
            cursor -= 1;
        }
        backslashes % 2 == 1
    }

    fn is_ascii_digit(&self, index: usize) -> bool {
        self.text(index).as_bytes()[0].is_ascii_digit()
    }

    fn is_ascii_alphanumeric(&self, index: usize) -> bool {
        self.text(index).as_bytes()[0].is_ascii_alphanumeric()
    }

    fn is_ascii_punctuation(&self, index: usize) -> bool {
        self.text(index).as_bytes()[0].is_ascii_punctuation()
    }

    fn parse_quote_prefixes(&mut self, line: TokenLine) -> usize {
        let mut cursor = line.start;
        loop {
            let marker = self.skip_up_to_three_spaces(cursor, line.end);
            if self.kind_at(marker, line.end) != Some(LexTokenKind::GreaterThan) {
                return cursor;
            }
            self.mark(marker, marker + 1, SyntaxClass::BlockMarker);
            cursor = marker + 1;
            if self.kind_at(cursor, line.end) == Some(LexTokenKind::Whitespace) {
                cursor += 1;
            }
        }
    }

    fn opening_fence(&self, line: TokenLine, content_start: usize) -> Option<OpenFence> {
        let start = self.skip_up_to_three_spaces(content_start, line.end);
        let marker = self.kind_at(start, line.end)?;
        if !matches!(marker, LexTokenKind::Backtick | LexTokenKind::Tilde) {
            return None;
        }
        let len = self.delimiter_run(start, line.end, marker);
        if len < 3 {
            return None;
        }
        if marker == LexTokenKind::Backtick
            && (start + len..line.end).any(|index| self.kind(index) == LexTokenKind::Backtick)
        {
            return None;
        }
        Some(OpenFence {
            marker,
            len,
            token_start: start,
            span: self.span(start, start + len),
        })
    }

    fn closing_fence(
        &self,
        line: TokenLine,
        content_start: usize,
        open: OpenFence,
    ) -> Option<(usize, usize)> {
        let start = self.skip_up_to_three_spaces(content_start, line.end);
        let len = self.delimiter_run(start, line.end, open.marker);
        if len < open.len {
            return None;
        }
        let end = start + len;
        if self.skip_whitespace(end, line.end) != line.end {
            return None;
        }
        Some((start, end))
    }

    fn parse_line_marker(&mut self, line: TokenLine, content_start: usize) -> Option<usize> {
        let marker = self.skip_up_to_three_spaces(content_start, line.end);
        if self.is_thematic_break(marker, line.end) {
            for index in marker..line.end {
                if self.kind(index) != LexTokenKind::Whitespace {
                    self.mark(index, index + 1, SyntaxClass::BlockMarker);
                }
            }
            return None;
        }

        let hashes = self.delimiter_run(marker, line.end, LexTokenKind::Hash);
        if (1..=6).contains(&hashes)
            && self.kind_at(marker + hashes, line.end) == Some(LexTokenKind::Whitespace)
        {
            self.mark(marker, marker + hashes, SyntaxClass::BlockMarker);
            return Some(self.skip_whitespace(marker + hashes, line.end));
        }

        let bullet = matches!(
            self.kind_at(marker, line.end),
            Some(LexTokenKind::Hyphen | LexTokenKind::Plus | LexTokenKind::Asterisk)
        ) && self.kind_at(marker + 1, line.end) == Some(LexTokenKind::Whitespace);
        let mut digits = marker;
        while digits < line.end && digits - marker < 9 && self.is_ascii_digit(digits) {
            digits += 1;
        }
        let ordered = digits > marker
            && matches!(
                self.kind_at(digits, line.end),
                Some(LexTokenKind::Period | LexTokenKind::CloseParen)
            )
            && self.kind_at(digits + 1, line.end) == Some(LexTokenKind::Whitespace);
        if bullet || ordered {
            let end = if bullet { marker + 1 } else { digits + 1 };
            self.mark(marker, end, SyntaxClass::BlockMarker);
            let content = self.skip_whitespace(end, line.end);
            if content + 2 < line.end
                && self.kind(content) == LexTokenKind::OpenBracket
                && self.kind(content + 2) == LexTokenKind::CloseBracket
                && (self.kind(content + 1) == LexTokenKind::Whitespace
                    || matches!(self.text(content + 1), "x" | "X"))
            {
                self.mark(content, content + 3, SyntaxClass::Delimiter);
                return Some(self.skip_whitespace(content + 3, line.end));
            }
            return Some(content);
        }
        Some(content_start)
    }

    fn is_thematic_break(&self, start: usize, end: usize) -> bool {
        let Some(marker) = (start..end)
            .map(|index| self.kind(index))
            .find(|kind| *kind != LexTokenKind::Whitespace)
        else {
            return false;
        };
        if !matches!(
            marker,
            LexTokenKind::Hyphen | LexTokenKind::Asterisk | LexTokenKind::Underscore
        ) {
            return false;
        }
        let mut count = 0;
        for index in start..end {
            let kind = self.kind(index);
            if kind == LexTokenKind::Whitespace {
                continue;
            }
            if kind != marker {
                return false;
            }
            count += 1;
        }
        count >= 3
    }

    fn parse_inline(
        &mut self,
        line: TokenLine,
        mut index: usize,
        table_context: bool,
        code_span: &mut Option<OpenCodeSpan>,
    ) {
        if let Some(open) = *code_span {
            if let Some((close, len)) = self.matching_backtick_run(index, line.end, open.len) {
                self.mark(
                    open.token_start,
                    open.token_start + open.len,
                    SyntaxClass::CodeDelimiter,
                );
                self.mark(close, close + len, SyntaxClass::CodeDelimiter);
                index = close + len;
                *code_span = None;
            } else {
                return;
            }
        }

        let mut emphasis = Vec::new();
        while index < line.end {
            let kind = self.kind(index);

            if self.dialect.extensions.math
                && kind == LexTokenKind::Backslash
                && self.kind_at(index + 1, line.end) == Some(LexTokenKind::OpenParen)
            {
                if let Some(close) = self.find_paren_math_close(index + 2, line.end) {
                    self.mark(index, index + 2, SyntaxClass::MathDelimiter);
                    self.mark(close, close + 2, SyntaxClass::MathDelimiter);
                    index = close + 2;
                } else {
                    if self.dialect.strict_diagnostics {
                        self.diagnostic(
                            DiagnosticCode::InlineMath,
                            self.span(index, index + 2),
                            DiagnosticSeverity::Warning,
                            "Unclosed inline math expression",
                            "Add a closing \\) delimiter",
                        );
                    }
                    index += 2;
                }
                continue;
            }

            if kind == LexTokenKind::Backslash
                && index + 1 < line.end
                && self.is_ascii_punctuation(index + 1)
            {
                self.mark(index, index + 2, SyntaxClass::Escape);
                index += 2;
                continue;
            }

            if kind == LexTokenKind::Backtick {
                let len = self.delimiter_run(index, line.end, LexTokenKind::Backtick);
                if let Some((close, close_len)) =
                    self.matching_backtick_run(index + len, line.end, len)
                {
                    self.mark(index, index + len, SyntaxClass::CodeDelimiter);
                    self.mark(close, close + close_len, SyntaxClass::CodeDelimiter);
                    index = close + close_len;
                } else {
                    *code_span = Some(OpenCodeSpan {
                        token_start: index,
                        len,
                        span: self.span(index, index + len),
                    });
                    return;
                }
                continue;
            }

            if self.dialect.extensions.math && kind == LexTokenKind::Dollar {
                let len = if self.kind_at(index + 1, line.end) == Some(LexTokenKind::Dollar) {
                    2
                } else {
                    1
                };
                let next = index + len;
                let valid_open = next < line.end && self.kind(next) != LexTokenKind::Whitespace;
                let close = valid_open
                    .then(|| self.find_math_close(line, next, len))
                    .flatten();
                if let Some(close) = close {
                    self.mark(index, index + len, SyntaxClass::MathDelimiter);
                    self.mark(close, close + len, SyntaxClass::MathDelimiter);
                    index = close + len;
                } else {
                    if self.dialect.strict_diagnostics {
                        self.diagnostic(
                            DiagnosticCode::InlineMath,
                            self.span(index, index + len),
                            DiagnosticSeverity::Warning,
                            "Unclosed inline math expression",
                            "Add a matching $ delimiter, or escape a literal dollar as \\$",
                        );
                    }
                    index += len;
                }
                continue;
            }

            if kind == LexTokenKind::OpenBracket
                || (kind == LexTokenKind::Bang
                    && self.kind_at(index + 1, line.end) == Some(LexTokenKind::OpenBracket))
            {
                let open_len = if kind == LexTokenKind::Bang { 2 } else { 1 };
                if self.dialect.extensions.footnotes
                    && kind == LexTokenKind::OpenBracket
                    && self.kind_at(index + 1, line.end) == Some(LexTokenKind::Caret)
                {
                    if let Some(close) = self.find_unescaped(
                        index + 2,
                        line.end,
                        LexTokenKind::CloseBracket,
                        line.start,
                    ) {
                        self.mark(index, index + 2, SyntaxClass::LinkDelimiter);
                        self.mark(close, close + 1, SyntaxClass::LinkDelimiter);
                        index = close + 1;
                        continue;
                    }
                }
                if let Some((close, end)) = self.inline_link(index, line.end, open_len, line.start)
                {
                    self.mark(index, index + open_len, SyntaxClass::LinkDelimiter);
                    self.mark(close, close + 2, SyntaxClass::LinkDelimiter);
                    self.mark(end, end + 1, SyntaxClass::LinkDelimiter);
                    index = end + 1;
                    continue;
                }
            }

            if table_context && kind == LexTokenKind::Pipe {
                self.mark(index, index + 1, SyntaxClass::TableDelimiter);
                index += 1;
                continue;
            }

            let delimiter_len = match kind {
                LexTokenKind::Tilde
                    if self.kind_at(index + 1, line.end) == Some(LexTokenKind::Tilde) =>
                {
                    2
                }
                LexTokenKind::Tilde | LexTokenKind::Caret
                    if self.dialect.extensions.superscript_subscript =>
                {
                    1
                }
                LexTokenKind::Asterisk | LexTokenKind::Underscore => {
                    if self.kind_at(index + 1, line.end) == Some(kind) {
                        2
                    } else {
                        1
                    }
                }
                _ => 0,
            };
            if delimiter_len > 0 {
                let can_open = index + delimiter_len < line.end
                    && self.kind(index + delimiter_len) != LexTokenKind::Whitespace;
                let can_close =
                    index > line.start && self.kind(index - 1) != LexTokenKind::Whitespace;
                let intraword_underscore = kind == LexTokenKind::Underscore
                    && index > line.start
                    && index + delimiter_len < line.end
                    && self.is_ascii_alphanumeric(index - 1)
                    && self.is_ascii_alphanumeric(index + delimiter_len);
                if !intraword_underscore && (can_open || can_close) {
                    let open_index = if can_close {
                        emphasis.iter().rposition(|open: &OpenEmphasis| {
                            open.kind == kind && open.len == delimiter_len
                        })
                    } else {
                        None
                    };
                    if let Some(open_index) = open_index {
                        let open = emphasis.remove(open_index);
                        self.mark(
                            open.token_start,
                            open.token_start + open.len,
                            SyntaxClass::Delimiter,
                        );
                        self.mark(index, index + delimiter_len, SyntaxClass::Delimiter);
                    } else if can_open {
                        emphasis.push(OpenEmphasis {
                            kind,
                            len: delimiter_len,
                            token_start: index,
                        });
                    }
                }
                index += delimiter_len;
                continue;
            }

            index += 1;
        }
    }

    fn matching_backtick_run(
        &self,
        mut start: usize,
        end: usize,
        opening_len: usize,
    ) -> Option<(usize, usize)> {
        while start < end {
            if self.kind(start) == LexTokenKind::Backtick {
                let len = self.delimiter_run(start, end, LexTokenKind::Backtick);
                if len == opening_len {
                    return Some((start, len));
                }
                start += len;
            } else {
                start += 1;
            }
        }
        None
    }

    fn find_math_close(&self, line: TokenLine, mut start: usize, len: usize) -> Option<usize> {
        while start < line.end {
            if self.kind(start) == LexTokenKind::Dollar
                && self.delimiter_run(start, line.end, LexTokenKind::Dollar) == len
                && !self.is_escaped(start, line.start)
                && start > line.start
                && self.kind(start - 1) != LexTokenKind::Whitespace
                && !(start + len < line.end && self.is_ascii_digit(start + len))
            {
                return Some(start);
            }
            start += 1;
        }
        None
    }

    fn find_paren_math_close(&self, mut start: usize, end: usize) -> Option<usize> {
        while start + 1 < end {
            if self.kind(start) == LexTokenKind::Backslash
                && self.kind(start + 1) == LexTokenKind::CloseParen
            {
                return Some(start);
            }
            start += 1;
        }
        None
    }

    fn inline_link(
        &self,
        start: usize,
        end: usize,
        open_len: usize,
        line_start: usize,
    ) -> Option<(usize, usize)> {
        let close = self.find_unescaped(
            start + open_len,
            end,
            LexTokenKind::CloseBracket,
            line_start,
        )?;
        if self.kind_at(close + 1, end) != Some(LexTokenKind::OpenParen) {
            return None;
        }
        let destination_end =
            self.find_unescaped(close + 2, end, LexTokenKind::CloseParen, line_start)?;
        Some((close, destination_end))
    }

    fn find_unescaped(
        &self,
        mut start: usize,
        end: usize,
        kind: LexTokenKind,
        line_start: usize,
    ) -> Option<usize> {
        while start < end {
            if self.kind(start) == kind && !self.is_escaped(start, line_start) {
                return Some(start);
            }
            start += 1;
        }
        None
    }
}

fn token_lines(tokens: &[LexToken]) -> Vec<TokenLine> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (index, token) in tokens.iter().enumerate() {
        if token.kind == LexTokenKind::Newline {
            let end = if index > start && tokens[index - 1].kind == LexTokenKind::CarriageReturn {
                index - 1
            } else {
                index
            };
            lines.push(TokenLine {
                start,
                end,
                terminator_start: end,
                full_end: index + 1,
            });
            start = index + 1;
        }
    }
    if start < tokens.len() {
        lines.push(TokenLine {
            start,
            end: tokens.len(),
            terminator_start: tokens.len(),
            full_end: tokens.len(),
        });
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::{
        DiagnosticCode, DiagnosticSeverity, LexTokenKind, MarkdownDialect, MarkdownParser,
        SourceSpan, SyntaxClass, lex,
    };

    fn parse(source: &str) -> super::SyntaxAnalysis {
        MarkdownParser {
            dialect: MarkdownDialect {
                strict_diagnostics: true,
                ..MarkdownDialect::default()
            },
        }
        .parse(source)
    }

    fn spans(source: &str, class: SyntaxClass) -> Vec<&str> {
        let analysis = parse(source);
        let mut ranges: Vec<SourceSpan> = Vec::new();
        for token in analysis.tokens.iter().filter(|token| token.class == class) {
            if let Some(previous) = ranges.last_mut()
                && previous.end == token.span.start
            {
                previous.end = token.span.end;
                continue;
            }
            ranges.push(token.span);
        }
        ranges
            .into_iter()
            .map(|span| &source[span.range()])
            .collect()
    }

    #[test]
    fn lexer_emits_one_lossless_token_per_unicode_character() {
        let source = "中文\r\n* $x";
        let tokens = lex(source);
        assert_eq!(tokens.len(), source.chars().count());
        let mut expected_start = 0;
        for (token, expected) in tokens.iter().zip(source.chars()) {
            assert_eq!(token.span.start, expected_start);
            assert_eq!(&source[token.span.range()], &expected.to_string());
            expected_start = token.span.end;
        }
        assert_eq!(expected_start, source.len());
        assert_eq!(tokens[2].kind, LexTokenKind::CarriageReturn);
        assert_eq!(tokens[3].kind, LexTokenKind::Newline);
        assert_eq!(tokens[4].kind, LexTokenKind::Asterisk);
        assert_eq!(tokens[6].kind, LexTokenKind::Dollar);
    }

    #[test]
    fn parser_output_is_lossless_and_unmatched_markers_stay_text() {
        let source = "plain *未闭合 $x **完整** `code";
        let analysis = parse(source);
        assert_eq!(analysis.tokens.len(), source.chars().count());
        let reconstructed = analysis
            .tokens
            .iter()
            .map(|token| &source[token.span.range()])
            .collect::<String>();
        assert_eq!(reconstructed, source);
        assert_eq!(spans(source, SyntaxClass::Delimiter), ["**", "**"]);
        let unmatched_star = source.find('*').unwrap();
        let unmatched_dollar = source.find('$').unwrap();
        let unmatched_backtick = source.find('`').unwrap();
        assert!(analysis.tokens.iter().any(|token| {
            token.span.start == unmatched_star && token.class == SyntaxClass::Text
        }));
        assert!(analysis.tokens.iter().any(|token| {
            token.span.start == unmatched_dollar && token.class == SyntaxClass::Text
        }));
        assert!(analysis.tokens.iter().any(|token| {
            token.span.start == unmatched_backtick && token.class == SyntaxClass::Text
        }));
    }

    #[test]
    fn whitespace_is_distinct_and_blank_lines_end_inline_code_scope() {
        assert_eq!(spans("a b\tc", SyntaxClass::Whitespace), [" ", "\t"]);

        let multiline = parse("`soft\nbreak`");
        assert!(multiline.diagnostics.is_empty());
        assert_eq!(
            spans("`soft\nbreak`", SyntaxClass::CodeDelimiter),
            ["`", "`"]
        );

        let interrupted = parse("`open\n\nnext");
        assert_eq!(interrupted.diagnostics.len(), 1);
        assert_eq!(interrupted.diagnostics[0].code, DiagnosticCode::CodeSpan);
        assert_eq!(spans("`open\n\nnext", SyntaxClass::BlankLine), ["\n"]);
        assert_eq!(interrupted.tokens[0].class, SyntaxClass::Text);
    }

    #[test]
    fn blank_lines_and_line_endings_are_lossless_structural_tokens() {
        let source = "第一段\r\n \t\r\n第二段\n\n```text\n\n```\n";
        let analysis = parse(source);
        assert_eq!(spans(source, SyntaxClass::BlankLine), [" \t\r\n", "\n"]);
        for token in &analysis.tokens {
            if matches!(&source[token.span.range()], "\n" | "\r") {
                assert!(matches!(
                    token.class,
                    SyntaxClass::LineEnding | SyntaxClass::BlankLine
                ));
            }
        }
        let reconstructed = analysis
            .tokens
            .iter()
            .map(|token| &source[token.span.range()])
            .collect::<String>();
        assert_eq!(reconstructed, source);
    }

    #[test]
    fn block_and_inline_tokens_keep_original_utf8_offsets() {
        let source = "> ## 标题\n- **粗体** 与 [链接](https://example.com)\n| 表 | 格 |\n";
        let analysis = parse(source);
        let mut merged: Vec<(String, SyntaxClass, usize, usize)> = Vec::new();
        for token in analysis.tokens.iter().filter(|token| {
            !matches!(
                token.class,
                SyntaxClass::Text
                    | SyntaxClass::Whitespace
                    | SyntaxClass::LineEnding
                    | SyntaxClass::BlankLine
            )
        }) {
            if let Some((previous, previous_class, _, previous_end)) = merged.last_mut()
                && *previous_class == token.class
                && *previous_end == token.span.start
            {
                previous.push_str(&source[token.span.range()]);
                *previous_end = token.span.end;
            } else {
                merged.push((
                    source[token.span.range()].to_owned(),
                    token.class,
                    token.span.start,
                    token.span.end,
                ));
            }
        }
        let merged: Vec<_> = merged
            .iter()
            .map(|(text, class, _, _)| (text.as_str(), *class))
            .collect();
        assert_eq!(
            merged,
            [
                (">", SyntaxClass::BlockMarker),
                ("##", SyntaxClass::BlockMarker),
                ("-", SyntaxClass::BlockMarker),
                ("**", SyntaxClass::Delimiter),
                ("**", SyntaxClass::Delimiter),
                ("[", SyntaxClass::LinkDelimiter),
                ("](", SyntaxClass::LinkDelimiter),
                (")", SyntaxClass::LinkDelimiter),
                ("|", SyntaxClass::TableDelimiter),
                ("|", SyntaxClass::TableDelimiter),
                ("|", SyntaxClass::TableDelimiter),
            ]
        );
    }

    #[test]
    fn code_and_math_contents_do_not_leak_markdown_tokens() {
        let source = "`*not bold* $x$` and $a **b**$";
        assert_eq!(spans(source, SyntaxClass::CodeDelimiter), ["`", "`"]);
        assert_eq!(spans(source, SyntaxClass::MathDelimiter), ["$", "$"]);
        assert!(spans(source, SyntaxClass::Delimiter).is_empty());
    }

    #[test]
    fn fenced_and_mermaid_blocks_remain_opaque() {
        let source = "```mermaid\ngraph TD; A-->B\n```\n\n~~~text\n**not markdown**\n~~~~\n";
        let analysis = parse(source);
        assert_eq!(
            spans(source, SyntaxClass::CodeDelimiter),
            ["```", "```", "~~~", "~~~~"]
        );
        assert!(analysis.diagnostics.is_empty());
    }

    #[test]
    fn strict_diagnostics_are_structured_and_serializable() {
        let source = "中文 $x + 1\n```rust\nfn main() {}";
        let analysis = parse(source);
        assert_eq!(analysis.diagnostics.len(), 2);
        assert_eq!(analysis.diagnostics[0].code, DiagnosticCode::InlineMath);
        assert_eq!(analysis.diagnostics[0].span, SourceSpan::new(7, 8));
        assert_eq!(
            analysis.diagnostics[0].severity,
            DiagnosticSeverity::Warning
        );
        assert_eq!(analysis.diagnostics[1].code, DiagnosticCode::CodeFence);
        let json = serde_json::to_string(&analysis).expect("analysis should serialize");
        assert!(json.contains("VMD001"));
        assert!(json.contains("VMD004"));
    }

    #[test]
    fn literal_dollars_require_escape_in_the_math_extension() {
        let source = r"价格 \$5；公式 $x$";
        let analysis = parse(source);
        assert!(analysis.diagnostics.is_empty());
        assert_eq!(spans(source, SyntaxClass::Escape), [r"\$"]);
        assert_eq!(spans(source, SyntaxClass::MathDelimiter), ["$", "$"]);

        let unescaped = parse("价格 US$5");
        assert_eq!(unescaped.diagnostics.len(), 1);
        assert_eq!(unescaped.diagnostics[0].code, DiagnosticCode::InlineMath);
    }

    #[test]
    fn strikethrough_and_subscript_delimiters_are_distinct() {
        assert_eq!(spans("~~删除~~", SyntaxClass::Delimiter), ["~~", "~~"]);
        assert_eq!(spans("H~2~O", SyntaxClass::Delimiter), ["~", "~"]);
        assert_eq!(spans("x^2^", SyntaxClass::Delimiter), ["^", "^"]);
    }

    #[test]
    fn extension_switches_do_not_change_or_reject_source() {
        let source = "$x$ and [^note]";
        let analysis = MarkdownParser::default().parse(source);
        assert_eq!(spans(source, SyntaxClass::MathDelimiter), ["$", "$"]);
        assert_eq!(spans(source, SyntaxClass::LinkDelimiter), ["[^", "]"]);
        assert!(analysis.diagnostics.is_empty());
        assert_eq!(source, "$x$ and [^note]");
    }
}
