//! The constructs of a note or fetched document that the Docx link rewrites
//! or reports, read from `pica-markdown`'s CST: images, links, raw HTML spans
//! and every node kind. Code spans, code blocks and math are never descended
//! into, so nothing inside them is rewritten, uploaded or counted.

use std::ops::Range;

use pica_markdown::cst::{child_of_kind, link_target, strip_outer, text_without_prefixes};
use pica_markdown::{DialectFlags, RedNode, SyntaxKind, SyntaxTree};

/// One inline image or link with an inline destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Target {
    /// Whole `![…](…)` or `[…](…)` span.
    pub range: Range<usize>,
    /// Raw text between the brackets, escapes preserved.
    pub label: String,
    /// Destination with escapes and character references decoded.
    pub dest: String,
}

/// One raw HTML node: an HTML block or an inline tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HtmlSpan {
    /// Byte span of the node.
    pub range: Range<usize>,
    /// Whether it is a whole HTML block (Markdown is not parsed inside).
    pub block: bool,
}

/// What one walk over a text found.
#[derive(Debug, Default)]
pub(super) struct Scan {
    /// Inline images, in document order.
    pub images: Vec<Target>,
    /// Inline links, in document order.
    pub links: Vec<Target>,
    /// Raw HTML nodes, in document order.
    pub html: Vec<HtmlSpan>,
    /// Every node kind met outside code, once each.
    pub kinds: Vec<SyntaxKind>,
    /// Spans whose text is literal: code, math, autolinks, destinations,
    /// titles and front matter. Tags are never read from them.
    pub opaque: Vec<Range<usize>>,
}

impl Scan {
    /// Whether `offset` lies inside a literal span.
    pub(super) fn is_opaque(&self, offset: usize) -> bool {
        self.opaque
            .iter()
            .any(|range| range.start <= offset && offset < range.end)
    }

    /// Whether `offset` lies inside a raw HTML node.
    pub(super) fn html_at(&self, offset: usize) -> Option<&HtmlSpan> {
        self.html
            .iter()
            .find(|span| span.range.start <= offset && offset < span.range.end)
    }
}

/// Parses `text` with the editor's dialect and collects what the link needs.
pub(super) fn scan(text: &str) -> Scan {
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let mut scan = Scan::default();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        let kind = node.kind();
        if !scan.kinds.contains(&kind) {
            scan.kinds.push(kind);
        }
        match kind {
            SyntaxKind::FencedCodeBlock
            | SyntaxKind::IndentedCodeBlock
            | SyntaxKind::MathBlock
            | SyntaxKind::CodeSpan
            | SyntaxKind::InlineMath
            | SyntaxKind::Autolink
            | SyntaxKind::Frontmatter
            | SyntaxKind::Destination
            | SyntaxKind::Title => scan.opaque.push(span(&node)),
            SyntaxKind::InlineContent => stack.extend(tree.inline(text, &node).child_nodes()),
            SyntaxKind::HtmlBlock | SyntaxKind::InlineHtml => scan.html.push(HtmlSpan {
                range: span(&node),
                block: kind == SyntaxKind::HtmlBlock,
            }),
            SyntaxKind::Image | SyntaxKind::Link => {
                if let Some(target) = target(text, &tree, &node) {
                    match kind {
                        SyntaxKind::Image => scan.images.push(target),
                        _ => scan.links.push(target),
                    }
                }
                stack.extend(node.child_nodes());
            }
            _ => stack.extend(node.child_nodes()),
        }
    }
    for list in [&mut scan.images, &mut scan.links] {
        list.sort_by_key(|target| target.range.start);
    }
    scan.html.sort_by_key(|span| span.range.start);
    scan
}

fn span(node: &RedNode) -> Range<usize> {
    let range = node.range();
    range.start.get()..range.end.get()
}

fn target(text: &str, tree: &SyntaxTree, node: &RedNode) -> Option<Target> {
    child_of_kind(node, SyntaxKind::Destination)?;
    let label = child_of_kind(node, SyntaxKind::LinkText)
        .map(|label| strip_outer(&text_without_prefixes(text, &label)).to_owned())
        .unwrap_or_default();
    Some(Target {
        range: span(node),
        label,
        dest: link_target(text, tree, node)?.destination,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dests(list: &[Target]) -> Vec<&str> {
        list.iter().map(|target| target.dest.as_str()).collect()
    }

    #[test]
    fn code_of_every_shape_hides_its_images_and_links() {
        let text = "`![x](a.png)`\n\n    ![i](indented.png)\n\n- item\n\n  ```\n  ![f](fenced.png)\n  ```\n\n> ~~~\n> ![q](quoted.png)\n> ~~~\n\n$$\n![m](math.png)\n$$\n\n![real](<b c.png>) [l](d.pdf)\n";
        let found = scan(text);
        assert_eq!(dests(&found.images), ["b c.png"]);
        assert_eq!(dests(&found.links), ["d.pdf"]);
        assert_eq!(&text[found.images[0].range.clone()], "![real](<b c.png>)");
        assert!(found.kinds.contains(&SyntaxKind::FencedCodeBlock));
    }

    #[test]
    fn labels_keep_escapes_and_destinations_are_decoded() {
        let text = "![a \\] [b] 🙂](https://h/p \"t\") ![](%E5%9B%BE&amp;.png)\n";
        let found = scan(text);
        assert_eq!(found.images[0].label, "a \\] [b] 🙂");
        assert_eq!(dests(&found.images), ["https://h/p", "%E5%9B%BE&.png"]);
    }

    #[test]
    fn html_blocks_and_inline_tags_are_spans_but_escaped_tags_are_not() {
        let text = "<table><tr><td>x</td></tr></table>\n\ntext <b>bold</b> and \\<whiteboard/> `<sheet/>`\n";
        let found = scan(text);
        let spans: Vec<(&str, bool)> = found
            .html
            .iter()
            .map(|span| (&text[span.range.clone()], span.block))
            .collect();
        assert_eq!(
            spans,
            [
                ("<table><tr><td>x</td></tr></table>\n", true),
                ("<b>", false),
                ("</b>", false),
            ]
        );
        assert!(found.html_at(text.find("<td>").unwrap_or(0)).is_some());
        assert!(
            found
                .html_at(text.find("whiteboard").unwrap_or(0))
                .is_none()
        );
    }

    #[test]
    fn crlf_text_keeps_byte_ranges() {
        let text = "a\r\n\r\n![p](x.png)\r\n";
        let found = scan(text);
        assert_eq!(&text[found.images[0].range.clone()], "![p](x.png)");
    }
}
