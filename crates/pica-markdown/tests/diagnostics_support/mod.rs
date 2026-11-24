//! Helpers shared by the diagnostics test suites.

// Each test binary uses a different subset of these helpers.
#![allow(dead_code)]

use pica_buffer::TextEdit;
use pica_markdown::{
    CodeAction, CodeActionKind, Diagnostic, DiagnosticCode, DiagnosticSet, DialectFlags, NodeFlags,
    RedNode, SyntaxKind, SyntaxTree, diagnostics,
};

/// Parses `text` with the Pica dialect and returns its diagnostics.
pub fn diags(text: &str) -> DiagnosticSet {
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    diagnostics(&tree, text)
}

/// The codes of the diagnostics of `text`, as strings, in order.
pub fn codes(text: &str) -> Vec<&'static str> {
    diags(text).iter().map(|d| d.code.as_str()).collect()
}

/// The diagnostics of `text` that have `code`.
pub fn with_code(text: &str, code: DiagnosticCode) -> Vec<Diagnostic> {
    diags(text)
        .iter()
        .filter(|d| d.code == code)
        .cloned()
        .collect()
}

/// The text a diagnostic's span covers.
pub fn spanned<'a>(text: &'a str, diagnostic: &Diagnostic) -> &'a str {
    &text[diagnostic.span.start.get()..diagnostic.span.end.get()]
}

/// Applies edits that are sorted, non-overlapping and in pre-edit
/// coordinates, checking those properties and the char boundaries.
pub fn apply_edits(text: &str, edits: &[TextEdit]) -> String {
    let mut out = String::new();
    let mut cursor = 0;
    for edit in edits {
        let (start, end) = (edit.range.start.get(), edit.range.end.get());
        assert!(start >= cursor, "edits overlap or are unsorted: {edits:?}");
        assert!(
            start <= end && end <= text.len(),
            "edit out of range: {edit:?}"
        );
        assert!(
            text.is_char_boundary(start) && text.is_char_boundary(end),
            "edit splits a char: {edit:?} in {text:?}"
        );
        out.push_str(&text[cursor..start]);
        out.push_str(&edit.replacement);
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    out
}

/// Applies one code action.
pub fn apply(text: &str, action: &CodeAction) -> String {
    apply_edits(text, &action.edits)
}

/// Returns the fix of `kind` of the only diagnostic of `text`.
pub fn only_fix(text: &str, kind: CodeActionKind) -> Option<CodeAction> {
    let set = diags(text);
    assert_eq!(
        set.len(),
        1,
        "expected exactly one diagnostic in {text:?}: {set:?}"
    );
    set.as_slice()[0]
        .fixes
        .iter()
        .find(|f| f.kind == kind)
        .cloned()
}

/// The kinds of the ancestors of `node`, outermost first, `node` included.
pub fn path(node: &RedNode) -> Vec<SyntaxKind> {
    let mut kinds: Vec<SyntaxKind> = node.ancestors().map(|n| n.kind()).collect();
    kinds.reverse();
    kinds
}

fn first_of(node: &RedNode, kind: SyntaxKind) -> Option<RedNode> {
    if node.kind() == kind {
        return Some(node.clone());
    }
    node.child_nodes().find_map(|child| first_of(&child, kind))
}

/// The unclosed-fence codes.
pub const UNCLOSED: [DiagnosticCode; 3] = [
    DiagnosticCode::Vmd001,
    DiagnosticCode::Vmd002,
    DiagnosticCode::Vmd005,
];

/// Asserts that applying `action` to `text` closes the block of `kind`:
/// it is of the same kind, has no `MISSING_CLOSE`, sits in the same
/// container chain, and no unclosed-fence diagnostic remains.
pub fn assert_closes(text: &str, action: &CodeAction, kind: SyntaxKind) -> String {
    let before = SyntaxTree::parse(text, DialectFlags::pica());
    let block = first_of(&before.root(), kind).expect("block before the fix");
    let fixed = apply(text, action);
    let after = SyntaxTree::parse(fixed.as_str(), DialectFlags::pica());
    let closed = first_of(&after.root(), kind).unwrap_or_else(|| {
        panic!(
            "no {kind:?} after {:?} on {text:?} -> {fixed:?}",
            action.kind
        )
    });
    assert!(
        !closed.flags().contains(NodeFlags::MISSING_CLOSE),
        "{:?} left the block unclosed: {text:?} -> {fixed:?}",
        action.kind
    );
    assert_eq!(
        path(&block),
        path(&closed),
        "{:?} moved the block to another container: {text:?} -> {fixed:?}",
        action.kind
    );
    let set = diagnostics(&after, fixed.as_str());
    assert!(
        set.iter().all(|d| !UNCLOSED.contains(&d.code)),
        "unclosed diagnostic remains after {:?}: {text:?} -> {fixed:?}",
        action.kind
    );
    fixed
}
