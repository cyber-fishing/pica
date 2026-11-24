//! A human-readable dump of a syntax tree, for tests and tooling.

use std::fmt::Write as _;

use pica_buffer::TextSource;

use crate::red::{RedElement, RedNode};

/// Renders `node` and its subtree as an indented listing.
///
/// Each node is printed as `Kind@start..end` followed by its flags in
/// brackets when it has any; each token as `Kind@start..end "text"` with the
/// text escaped like a Rust string. Children are indented by two spaces.
///
/// ```
/// use pica_markdown::{DialectFlags, SyntaxTree, debug_tree};
///
/// let tree = SyntaxTree::parse("# Hi\n", DialectFlags::commonmark());
/// assert_eq!(
///     debug_tree(&tree.root(), "# Hi\n"),
///     "Document@0..5\n  Heading@0..5\n    HeadingMarker@0..1\n      HashRun@0..1 \"#\"\n    \
///      Whitespace@1..2 \" \"\n    InlineContent@2..4\n      Text@2..4 \"Hi\"\n    \
///      LineEnding@4..5 \"\\n\"\n",
/// );
/// ```
#[must_use]
pub fn debug_tree(node: &RedNode, source: &(impl TextSource + ?Sized)) -> String {
    let mut out = String::new();
    let mut stack = vec![(RedElement::Node(node.clone()), 0_usize)];
    while let Some((element, depth)) = stack.pop() {
        let indent = "  ".repeat(depth);
        let range = element.range();
        match &element {
            RedElement::Node(node) => {
                let _ = write!(
                    out,
                    "{indent}{:?}@{}..{}",
                    node.kind(),
                    range.start.get(),
                    range.end.get()
                );
                let flags: Vec<&str> = node.flags().iter_names().map(|(name, _)| name).collect();
                if !flags.is_empty() {
                    let _ = write!(out, " [{}]", flags.join("|"));
                }
                out.push('\n');
                let children: Vec<RedElement> = node.children().collect();
                stack.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
            }
            RedElement::Token(token) => {
                let text = source.slice(range.clone());
                let _ = writeln!(
                    out,
                    "{indent}{:?}@{}..{} {:?}",
                    token.kind(),
                    range.start.get(),
                    range.end.get(),
                    text
                );
            }
        }
    }
    out
}
