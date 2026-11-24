//! Resolving where links, images and autolinks point.

use pica_buffer::Rope;
use pica_markdown::cst::link_target as resolve;
use pica_markdown::{RedNode, SyntaxTree};

use super::types::LinkTarget;

/// The target of a `Link`, `Image` or `Autolink` node. The destination is the
/// one `pica-markdown` resolves for the HTML renderer and export: escapes and
/// character references decoded, empty when a reference has no definition.
pub(super) fn link_target(text: &Rope, syntax: &SyntaxTree, node: &RedNode) -> LinkTarget {
    LinkTarget {
        destination: resolve(text, syntax, node)
            .map(|target| target.destination)
            .unwrap_or_default(),
        node: node.range(),
    }
}

#[cfg(test)]
mod tests {
    use pica_buffer::Rope;
    use pica_markdown::cst::child_of_kind;
    use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree};

    use super::link_target;

    /// The destinations of the first paragraph's links, images and autolinks.
    fn destinations(markdown: &str) -> Vec<String> {
        let text = Rope::from(markdown);
        let tree = SyntaxTree::parse(&text, DialectFlags::pica());
        let paragraph = tree
            .root()
            .child_nodes()
            .find(|node| node.kind() == SyntaxKind::Paragraph);
        let content = paragraph.and_then(|p| child_of_kind(&p, SyntaxKind::InlineContent));
        let Some(content) = content else {
            return Vec::new();
        };
        tree.inline(&text, &content)
            .child_nodes()
            .filter(|node| {
                matches!(
                    node.kind(),
                    SyntaxKind::Link | SyntaxKind::Image | SyntaxKind::Autolink
                )
            })
            .map(|node| link_target(&text, &tree, &node).destination)
            .collect()
    }

    #[test]
    fn destinations_match_the_html_renderer() {
        assert_eq!(
            destinations("[t](/u?a=1&amp;b=2) [j](&#106;avascript:x) <me@x.org> [中](/文\\_a)\n"),
            ["/u?a=1&b=2", "javascript:x", "mailto:me@x.org", "/文_a"]
        );
        assert_eq!(
            destinations(
                "[a][r] [b]

[r]: /r&amp;1
"
            ),
            ["/r&1"]
        );
    }
}
