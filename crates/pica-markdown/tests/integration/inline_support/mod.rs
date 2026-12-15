//! Helpers shared by the inline-level integration tests.

// Each test binary uses a different subset of these helpers.
#![allow(dead_code)]

use pica_markdown::{
    DialectFlags, HtmlOptions, RawHtml, RedElement, RedNode, SyntaxKind, SyntaxTree, UrlPolicy,
    render_html, token_text_matches,
};

/// Collects every `InlineContent` node of the tree in document order.
pub fn inline_contents(root: &RedNode) -> Vec<RedNode> {
    let mut found = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        if node.kind() == SyntaxKind::InlineContent {
            found.push(node);
            continue;
        }
        let mut children: Vec<RedNode> = node.child_nodes().collect();
        children.reverse();
        stack.extend(children);
    }
    found
}

/// Resolves every `InlineContent` node of `text`.
pub fn resolved(text: &str, dialect: DialectFlags) -> Vec<RedNode> {
    let tree = SyntaxTree::parse(text, dialect);
    inline_contents(&tree.root())
        .iter()
        .map(|content| tree.inline(text, content))
        .collect()
}

/// The kinds of the child nodes of `node`.
pub fn node_kinds(node: &RedNode) -> Vec<SyntaxKind> {
    node.child_nodes().map(|child| child.kind()).collect()
}

/// Finds the first descendant of `kind` in pre-order.
pub fn find_kind(node: &RedNode, kind: SyntaxKind) -> Option<RedNode> {
    if node.kind() == kind {
        return Some(node.clone());
    }
    node.child_nodes().find_map(|child| find_kind(&child, kind))
}

/// Asserts that resolving every inline content of `text` is lossless: the
/// same range, the leaves cover the same bytes in order, and every token
/// matches its kind.
pub fn assert_inline_lossless(text: &str, dialect: DialectFlags) {
    let tree = SyntaxTree::parse(text, dialect);
    for content in inline_contents(&tree.root()) {
        let resolved = tree.inline(text, &content);
        assert_eq!(resolved.range(), content.range(), "range in {text:?}");
        assert_eq!(resolved.kind(), SyntaxKind::InlineContent);
        let mut position = content.range().start;
        for token in resolved.descendant_tokens() {
            let range = token.range();
            assert_eq!(range.start, position, "gap before {token:?} in {text:?}");
            assert!(range.end > range.start, "empty token in {text:?}");
            let piece = text
                .get(range.start.get()..range.end.get())
                .unwrap_or_else(|| panic!("{token:?} splits a char in {text:?}"));
            assert!(
                token_text_matches(token.kind(), piece),
                "{token:?} = {piece:?} does not match its kind in {text:?}"
            );
            position = range.end;
        }
        assert_eq!(position, content.range().end, "coverage of {text:?}");
        let unresolved: String = content
            .descendant_tokens()
            .iter()
            .map(|t| &text[t.range().start.get()..t.range().end.get()])
            .collect();
        let rebuilt: String = resolved
            .descendant_tokens()
            .iter()
            .map(|t| &text[t.range().start.get()..t.range().end.get()])
            .collect();
        assert_eq!(rebuilt, unresolved);
    }
    // The renderer walks the same trees; it must not panic either.
    let _ = render_html(&tree, text, HtmlOptions::default());
}

/// Renders `text` with raw HTML passed through.
pub fn html(text: &str, dialect: DialectFlags) -> String {
    let tree = SyntaxTree::parse(text, dialect);
    render_html(
        &tree,
        text,
        HtmlOptions {
            raw_html: RawHtml::Passthrough,
            urls: UrlPolicy::AsWritten,
        },
    )
}

/// The text of the leaves of an element, for assertions.
pub fn element_text(text: &str, element: &RedElement) -> String {
    let range = element.range();
    text[range.start.get()..range.end.get()].to_owned()
}

/// Renders a node as an S-expression: nodes as `(Kind child ...)`, tokens as
/// their quoted text.
pub fn sexp(node: &RedNode, text: &str) -> String {
    let parts: Vec<String> = node
        .children()
        .map(|child| match child {
            RedElement::Node(child) => sexp(&child, text),
            RedElement::Token(token) => {
                let range = token.range();
                format!("{:?}", &text[range.start.get()..range.end.get()])
            }
        })
        .collect();
    format!("({:?} {})", node.kind(), parts.join(" "))
}

/// Resolves the first inline content of `text` and renders it with [`sexp`],
/// without the root `InlineContent` wrapper.
pub fn inline_sexp(text: &str, dialect: DialectFlags) -> String {
    let node = resolved(text, dialect).remove(0);
    let parts: Vec<String> = node
        .children()
        .map(|child| match child {
            RedElement::Node(child) => sexp(&child, text),
            RedElement::Token(token) => {
                let range = token.range();
                format!("{:?}", &text[range.start.get()..range.end.get()])
            }
        })
        .collect();
    parts.join(" ")
}
