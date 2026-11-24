//! `VMD104`: a table body row whose cell count differs from the header's.

use pica_buffer::{TextEdit, TextSource};

use super::facts::Ctx;
use super::{CodeAction, CodeActionKind, Diagnostic, DiagnosticCode};
use crate::cst::child_of_kind;
use crate::red::{RedElement, RedNode};
use crate::syntax_kind::{SyntaxKind, TokenKind};

/// Reports the body rows of `table` that do not have the header's cell count.
pub(super) fn analyse<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    table: &RedNode,
) -> Vec<Diagnostic> {
    let Some(header) = child_of_kind(table, SyntaxKind::TableHeaderRow) else {
        return Vec::new();
    };
    let expected = cell_count(&header);
    table
        .child_nodes()
        .filter(|row| row.kind() == SyntaxKind::TableBodyRow)
        .filter_map(|row| diagnostic(ctx, &row, expected))
        .collect()
}

fn cell_count(row: &RedNode) -> usize {
    row.child_nodes()
        .filter(|cell| cell.kind() == SyntaxKind::TableCell)
        .count()
}

fn diagnostic<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    row: &RedNode,
    expected: usize,
) -> Option<Diagnostic> {
    let found = cell_count(row);
    if found == expected {
        return None;
    }
    let elements: Vec<RedElement> = row.children().collect();
    let is_prefix = |element: &RedElement| matches!(element, RedElement::Node(node) if node.kind() == SyntaxKind::ContainerPrefix);
    let is_line_ending = |element: &RedElement| matches!(element, RedElement::Token(token) if token.kind() == TokenKind::LineEnding);
    let is_whitespace = |element: &RedElement| matches!(element, RedElement::Token(token) if token.kind() == TokenKind::Whitespace);
    let start = elements.iter().find(|e| !is_prefix(e))?.range().start;
    let end = elements
        .iter()
        .rev()
        .find(|e| !is_line_ending(e))?
        .range()
        .end;
    // Cells are appended after the last element that is not trailing space.
    let last = elements
        .iter()
        .rev()
        .find(|e| !is_line_ending(e) && !is_whitespace(e))?;
    let mut diagnostic = Diagnostic::new(
        DiagnosticCode::Vmd104,
        start..end,
        ctx.owning.clone(),
        vec![
            ("expected".to_owned(), expected.to_string()),
            ("found".to_owned(), found.to_string()),
        ],
        format!("Table row has {found} cells but the header has {expected}"),
    );
    if found < expected {
        // A trailing pipe closes the last cell; without one a pipe is needed
        // first, which also gives the row the pipe style of the other rows.
        let closed = matches!(last, RedElement::Token(token) if token.kind() == TokenKind::Pipe);
        let pipes = expected - found + usize::from(!closed);
        let at = last.range().end;
        diagnostic.fixes.push(CodeAction {
            kind: CodeActionKind::PadTableRow,
            fallback_title: "Add the missing cells".to_owned(),
            is_preferred: true,
            edits: vec![TextEdit::insert(at, " |".repeat(pipes))],
        });
    }
    Some(diagnostic)
}
