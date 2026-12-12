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
    let root = tree.root();
    let mut blocks = root.child_nodes();
    let mut stack = Vec::new();
    while let Some(node) = stack
        .pop()
        .or_else(|| blocks.next())
        .filter(|_| !cancelled())
    {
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

/// Only skipped prefixes and normalized CRLFs change the translation
/// from parser byte offsets back to the source. A plain block of any
/// length needs no extra allocation for its map.
struct MappedText {
    text: String,
    origin: usize,
    // Pairs of (normalized byte offset, source offset minus normalized offset).
    shifts: Vec<(usize, usize)>,
    trailing_cr: Option<usize>,
}

impl MappedText {
    fn new(source: &(impl TextSource + ?Sized), node: &RedNode) -> Self {
        let mut mapped = Self {
            text: String::new(),
            origin: node.range().start.get(),
            shifts: Vec::new(),
            trailing_cr: None,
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
                    let base = range.start.get();
                    self.push_text(base, &source.slice(range));
                }
            }
        }
    }

    fn push_text(&mut self, base: usize, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut from = usize::from(self.trailing_cr == Some(base) && text.starts_with('\n'));
        self.record_offset(base + from);
        for (i, _) in text.match_indices('\r') {
            self.text.push_str(&text[from..i]);
            self.text.push('\n');
            from = i + 1;
            if text.as_bytes().get(from) == Some(&b'\n') {
                from += 1;
                self.record_offset(base + from);
            }
        }
        self.text.push_str(&text[from..]);
        self.trailing_cr = text.ends_with('\r').then_some(base + text.len());
    }

    fn record_offset(&mut self, source: usize) {
        let at = self.text.len();
        let shift = source - at;
        if at == 0 {
            self.origin = shift;
        } else if self.shifts.last().map_or(self.origin, |p| p.1) != shift {
            if let Some(last) = self.shifts.last_mut().filter(|last| last.0 == at) {
                last.1 = shift;
            } else {
                self.shifts.push((at, shift));
            }
        }
    }

    fn offset(&self, at: usize) -> BufferOffset {
        let at = at.min(self.text.len());
        let n = self.shifts.partition_point(|p| p.0 <= at);
        let shift = self.shifts[..n].last().map_or(self.origin, |p| p.1);
        BufferOffset::new(at + shift)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_line_needs_no_offset_per_byte_and_split_crlf_maps_once() {
        let mut mapped = MappedText {
            text: String::new(),
            origin: 0,
            shifts: Vec::new(),
            trailing_cr: None,
        };
        let line = "甲🙂".repeat(100_000);
        mapped.push_text(45, &line);
        assert!(mapped.shifts.is_empty());
        let at = 45 + line.len();
        mapped.push_text(at, "\r");
        mapped.push_text(at + 1, "\nZ\r\n\rA");
        assert_eq!(&mapped.text[line.len()..], "\nZ\n\nA");
        assert_eq!(mapped.offset(line.len()).get(), at);
        assert_eq!(mapped.offset(line.len() + 1).get(), at + 2);
        assert_eq!(mapped.offset(line.len() + 4).get(), at + 6);
        assert_eq!(mapped.shifts.len(), 2);
    }

    #[test]
    fn diagnostics_point_at_exact_utf8_bytes_after_prefix_and_crlf() {
        let doc = "> ~~~mermaid\r\n> flowchart TD\r\n>   甲🙂 --> 乙\r\n>   C\r\n> ~~~\r\n";
        let tree = SyntaxTree::parse(doc, pica_markdown::DialectFlags::pica());
        let quote = child_of_kind(&tree.root(), SyntaxKind::BlockQuote).unwrap();
        let fence = child_of_kind(&quote, SyntaxKind::FencedCodeBlock).unwrap();
        let body = child_of_kind(&fence, SyntaxKind::CodeBody).unwrap();
        let mapped = MappedText::new(doc, &body);
        assert_eq!(mapped.text, "flowchart TD\n  甲🙂 --> 乙\n  C\n");
        for label in ["flowchart", "甲", "🙂", "乙", "C"] {
            let at = mapped.text.find(label).unwrap();
            let span = mapped.range(at..at + label.len());
            assert_eq!(&doc[span.start.get()..span.end.get()], label);
        }
        assert_eq!(mapped.line_range(2, 4).start.get(), doc.find('🙂').unwrap());
        assert_eq!(mapped.line_range(3, 1).start.get(), doc.find('C').unwrap());
    }
}
