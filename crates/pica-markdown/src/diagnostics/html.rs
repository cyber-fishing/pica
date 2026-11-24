//! `VMD204`: raw HTML the safety policy does not allow.
//!
//! The scan itself lives in [`crate::html_safety`]; this module only feeds
//! it the text of an `HtmlBlock` or `InlineHtml` node and maps the results
//! back to the source.

use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};

use super::facts::Ctx;
use super::{Diagnostic, DiagnosticCode};
use crate::html_safety::{HtmlIssue, HtmlIssueKind, scan_html};
use crate::red::{RedElement, RedNode};
use crate::syntax_kind::SyntaxKind;

/// The text of a node without its container prefixes, with the positions
/// needed to map offsets in it back to the source.
struct Fragment {
    text: String,
    /// `(offset in text, offset in source)` of the start of every piece.
    pieces: Vec<(usize, BufferOffset)>,
}

impl Fragment {
    fn collect<S: TextSource + ?Sized>(source: &S, node: &RedNode) -> Self {
        let mut text = String::new();
        let mut pieces = Vec::new();
        let mut stack = vec![node.children().collect::<Vec<_>>().into_iter()];
        while let Some(level) = stack.last_mut() {
            match level.next() {
                None => {
                    stack.pop();
                }
                Some(RedElement::Token(token)) => {
                    pieces.push((text.len(), token.range().start));
                    text.push_str(&source.slice(token.range()));
                }
                Some(RedElement::Node(child)) if child.kind() == SyntaxKind::ContainerPrefix => {}
                Some(RedElement::Node(child)) => {
                    stack.push(child.children().collect::<Vec<_>>().into_iter());
                }
            }
        }
        Self { text, pieces }
    }

    /// Maps the offset of a byte of the text to the source.
    fn source_offset(&self, at: usize) -> BufferOffset {
        let index = self.pieces.partition_point(|&(start, _)| start <= at);
        index
            .checked_sub(1)
            .and_then(|index| self.pieces.get(index))
            .map_or(BufferOffset::ZERO, |&(start, source)| source + (at - start))
    }

    /// Maps a range of the text to the source, keeping the end inside the
    /// piece the range ends in.
    fn source_range(&self, range: &Range<BufferOffset>) -> Range<BufferOffset> {
        let start = self.source_offset(range.start.get());
        let end = if range.end > range.start {
            self.source_offset(range.end.get() - 1) + 1
        } else {
            start
        };
        start..end
    }
}

/// Reports every policy violation in an `HtmlBlock` or `InlineHtml` node.
pub(super) fn analyse_node<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    node: &RedNode,
) -> Vec<Diagnostic> {
    let fragment = Fragment::collect(ctx.source, node);
    scan_html(&fragment.text, BufferOffset::ZERO)
        .into_iter()
        .map(|issue| diagnostic(ctx, &fragment, &issue))
        .collect()
}

fn diagnostic<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    fragment: &Fragment,
    issue: &HtmlIssue,
) -> Diagnostic {
    let message = match issue.kind {
        HtmlIssueKind::ForbiddenTag => format!("HTML `{}` is not allowed", issue.name),
        HtmlIssueKind::EventHandlerAttribute => {
            format!("Event handler attribute `{}` is not allowed", issue.name)
        }
        HtmlIssueKind::ForbiddenAttribute => {
            format!("Attribute `{}` is not allowed", issue.name)
        }
        HtmlIssueKind::UnsafeUrl => format!("Unsafe URL in attribute `{}`", issue.name),
        HtmlIssueKind::UnsafeStyle => "Unsafe inline style".to_owned(),
    };
    Diagnostic::new(
        DiagnosticCode::Vmd204,
        fragment.source_range(&issue.range),
        ctx.owning.clone(),
        vec![
            ("issue".to_owned(), issue.kind.as_str().to_owned()),
            ("name".to_owned(), issue.name.clone()),
        ],
        message,
    )
}
