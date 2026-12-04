//! Embedded-language diagnostics over the shared Markdown CST.
//!
//! This host-side adapter keeps LaTeX and Mermaid parsers out of the Markdown
//! front end. The mapped text records a real buffer offset at every UTF-8
//! boundary, including across container prefixes and CRLF normalisation.

use std::ops::Range;

use mermaid_rs_renderer::ParseError;
use pica_buffer::{BufferOffset, TextSource};
use pica_markdown::cst::{child_of_kind, text_without_prefixes};
use pica_markdown::{
    Diagnostic, DiagnosticCode, DiagnosticSet, RedElement, RedNode, SyntaxKind, SyntaxTree,
    TokenKind,
};

/// Validates all math and Mermaid blocks in one immutable document snapshot.
pub(super) fn analyse(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    cancelled: impl Fn() -> bool,
) -> DiagnosticSet {
    let mut out = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop().filter(|_| !cancelled()) {
        match node.kind() {
            SyntaxKind::MathBlock => {
                if let Some(body) = child_of_kind(&node, SyntaxKind::MathBody) {
                    latex(source, &body, &mut out);
                }
            }
            SyntaxKind::InlineContent => {
                // Inline math starts with a dollar run or an escaped paren.
                if !tree.dialect().math
                    || !node.children().any(|child| {
                        matches!(child, RedElement::Token(token)
                            if matches!(token.kind(), TokenKind::DollarRun | TokenKind::Backslash))
                    })
                {
                    continue;
                }
                let resolved = tree.inline(source, &node);
                let mut inline = vec![resolved];
                while let Some(parent) = inline.pop().filter(|_| !cancelled()) {
                    for child in parent.child_nodes() {
                        if child.kind() == SyntaxKind::InlineMath {
                            if let Some(body) = child_of_kind(&child, SyntaxKind::MathBody) {
                                latex(source, &body, &mut out);
                            }
                        } else {
                            inline.push(child);
                        }
                    }
                }
            }
            SyntaxKind::FencedCodeBlock if is_mermaid(source, &node) => {
                if let Some(body) = child_of_kind(&node, SyntaxKind::CodeBody) {
                    mermaid(source, &body, &mut out);
                }
            }
            SyntaxKind::CodeBody | SyntaxKind::MathBody => {}
            _ => stack.extend(node.child_nodes()),
        }
    }
    out.into_iter().collect()
}

fn owning(node: &RedNode) -> Range<BufferOffset> {
    node.ancestors()
        .find(|node| {
            node.parent()
                .is_some_and(|parent| parent.parent().is_none())
        })
        .unwrap_or_else(|| node.clone())
        .range()
}

fn is_mermaid(source: &(impl TextSource + ?Sized), node: &RedNode) -> bool {
    child_of_kind(node, SyntaxKind::InfoString).is_some_and(|info| {
        text_without_prefixes(source, &info)
            .split_whitespace()
            .next()
            .is_some_and(|language| language.eq_ignore_ascii_case("mermaid"))
    })
}

/// Text after removing container prefixes, with a source offset for every
/// byte boundary. A CRLF pair becomes one `\n`, as in the HTML/math consumers.
struct MappedText {
    text: String,
    offsets: Vec<BufferOffset>,
}

impl MappedText {
    fn new(source: &(impl TextSource + ?Sized), node: &RedNode) -> Self {
        let mut mapped = Self {
            text: String::new(),
            offsets: vec![node.range().start],
        };
        mapped.push_node(source, node);
        mapped
    }

    fn push_node(&mut self, source: &(impl TextSource + ?Sized), node: &RedNode) {
        for element in node.children() {
            match element {
                RedElement::Node(child) if child.kind() == SyntaxKind::ContainerPrefix => {}
                RedElement::Node(child) => self.push_node(source, &child),
                RedElement::Token(token) => {
                    let range = token.range();
                    let text = source.slice(range.clone());
                    let base = range.start.get();
                    let mut chars = text.char_indices().peekable();
                    while let Some((relative, c)) = chars.next() {
                        let start = base + relative;
                        let end = start + c.len_utf8();
                        match c {
                            '\r' if chars.peek().is_some_and(|(_, next)| *next == '\n') => {}
                            '\r' => {
                                self.text.push('\n');
                                self.offsets.push(BufferOffset::new(end));
                            }
                            '\n' if start > range.start.get()
                                && text
                                    .get(..relative)
                                    .is_some_and(|before| before.ends_with('\r')) =>
                            {
                                self.text.push('\n');
                                if let Some(last) = self.offsets.last_mut() {
                                    *last = BufferOffset::new(end);
                                }
                            }
                            _ => {
                                self.text.push(c);
                                for offset in start + 1..=end {
                                    self.offsets.push(BufferOffset::new(offset));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn offset(&self, at: usize) -> BufferOffset {
        self.offsets
            .get(at.min(self.text.len()))
            .copied()
            .unwrap_or_else(|| self.offsets.last().copied().unwrap_or(BufferOffset::ZERO))
    }

    fn range(&self, range: Range<usize>) -> Range<BufferOffset> {
        self.offset(range.start)..self.offset(range.end)
    }

    fn line_range(&self, line: u32, column: u32) -> Range<BufferOffset> {
        let line = usize::try_from(line.saturating_sub(1)).unwrap_or(usize::MAX);
        let column = usize::try_from(column.saturating_sub(1)).unwrap_or(usize::MAX);
        let mut lines = self.text.split('\n');
        let Some(text) = lines.nth(line) else {
            let end = self.text.len();
            return self.range(end..end);
        };
        let start = self
            .text
            .split('\n')
            .take(line)
            .fold(0, |offset, previous| offset + previous.len() + 1);
        let byte_column = text
            .char_indices()
            .nth(column)
            .map_or(text.len(), |(offset, _)| offset);
        let trimmed_start = text.len() - text.trim_start().len();
        let content_end = text.trim_end().len();
        if content_end <= trimmed_start {
            return self.range(start..start);
        }
        let at = (start + byte_column).clamp(start + trimmed_start, start + content_end);
        self.range(at..at)
    }
}

fn latex(source: &(impl TextSource + ?Sized), body: &RedNode, out: &mut Vec<Diagnostic>) {
    let mapped = MappedText::new(source, body);
    if mapped.text.trim().is_empty() {
        return;
    }
    if let Err(error) = ratex_parser::parse(&mapped.text) {
        let span = error.loc.map_or_else(
            || body.range(),
            |location| mapped.range(location.start..location.end.max(location.start)),
        );
        out.push(Diagnostic::new(
            DiagnosticCode::Vmd201,
            span,
            owning(body),
            vec![("error".to_owned(), error.message.clone())],
            format!("Invalid LaTeX: {}", error.message),
        ));
    }
}

fn mermaid(source: &(impl TextSource + ?Sized), body: &RedNode, out: &mut Vec<Diagnostic>) {
    let mapped = MappedText::new(source, body);
    if mapped.text.trim().is_empty() {
        return;
    }
    if let Err(error) = mermaid_rs_renderer::parse_mermaid_strict(&mapped.text) {
        let (line, column) = match &error {
            ParseError::UnknownParticipant { line, .. } => (*line, 1),
            ParseError::UnclosedSubgraph { opened_at } => (*opened_at, 1),
            ParseError::UnexpectedToken { line, col, .. }
            | ParseError::InvalidDirective { line, col, .. } => (*line, *col),
            _ => (1, 1),
        };
        out.push(Diagnostic::new(
            DiagnosticCode::Vmd202,
            mapped.line_range(line, column),
            owning(body),
            vec![
                ("line".to_owned(), line.to_string()),
                ("error".to_owned(), error.to_string()),
            ],
            format!("Invalid Mermaid: {error}"),
        ));
    }
}
