//! Block-level HTML rendering (CommonMark §4, §5).
//!
//! Recursion follows the nesting of block containers, which the block parser
//! bounds, so the stack depth is bounded as well.

use pica_buffer::TextSource;

use super::RawHtml;
use super::Renderer;
use super::escape::normalize_newlines;
use crate::cst::{child_of_kind, first_token, text_without_prefixes, token_text};
use crate::green::NodeFlags;
use crate::html_safety::sanitize_html;
use crate::red::RedNode;
use crate::syntax_kind::{SyntaxKind, TokenKind};

impl<S: TextSource + ?Sized> Renderer<'_, S> {
    /// Renders the blocks inside a container. `tight` is `true` for the
    /// children of an item of a tight list, whose paragraphs have no tags.
    pub(super) fn render_blocks(&mut self, parent: &RedNode, tight: bool) {
        for child in parent.child_nodes() {
            self.render_block(&child, tight);
        }
    }

    fn render_block(&mut self, node: &RedNode, tight: bool) {
        match node.kind() {
            SyntaxKind::Paragraph => self.paragraph(node, tight),
            SyntaxKind::Heading => self.heading(node),
            SyntaxKind::ThematicBreak => {
                self.out.cr();
                self.out.tag("<hr />");
                self.out.cr();
            }
            SyntaxKind::FencedCodeBlock => self.fenced_code(node),
            SyntaxKind::IndentedCodeBlock => self.indented_code(node),
            SyntaxKind::HtmlBlock => self.html_block(node),
            SyntaxKind::BlockQuote => {
                self.out.cr();
                self.out.tag("<blockquote>");
                self.out.cr();
                self.render_blocks(node, false);
                self.out.cr();
                self.out.tag("</blockquote>");
                self.out.cr();
            }
            SyntaxKind::Callout => self.callout(node),
            SyntaxKind::List => self.list(node),
            SyntaxKind::Table => self.table(node),
            SyntaxKind::MathBlock => self.math_block(node),
            SyntaxKind::FootnoteDefinition => self.footnotes.push(node.clone()),
            // Roles, blank lines, link definitions and frontmatter render
            // nothing.
            _ => {}
        }
    }

    /// Renders the inline content of a paragraph, heading or cell.
    pub(super) fn block_inlines(&mut self, block: &RedNode) {
        if let Some(content) = child_of_kind(block, SyntaxKind::InlineContent) {
            self.inlines(&content);
        }
    }

    fn paragraph(&mut self, node: &RedNode, tight: bool) {
        if self.glossary.is_glossary_block_range(&node.range()) {
            return;
        }
        if tight {
            self.block_inlines(node);
            return;
        }
        self.out.cr();
        self.out.tag("<p>");
        self.block_inlines(node);
        self.out.tag("</p>");
        self.out.cr();
    }

    /// The level of an ATX or setext heading.
    fn heading_level(node: &RedNode) -> usize {
        child_of_kind(node, SyntaxKind::HeadingMarker)
            .and_then(|marker| first_token(&marker))
            .map_or(1, |token| match token.kind() {
                TokenKind::HashRun => token.range().end.get() - token.range().start.get(),
                TokenKind::EqualsRun => 1,
                _ => 2,
            })
    }

    fn heading(&mut self, node: &RedNode) {
        let level = Self::heading_level(node);
        self.out.cr();
        self.out.tag(&format!("<h{level}>"));
        let prev = self.in_link;
        self.in_link = true;
        self.block_inlines(node);
        self.in_link = prev;
        self.out.tag(&format!("</h{level}>"));
        self.out.cr();
    }

    pub(super) fn code_block(&mut self, language: Option<&str>, literal: &str) {
        self.out.cr();
        self.out.tag("<pre><code");
        if let Some(language) = language {
            self.out.tag(" class=\"language-");
            let mut escaped = String::new();
            super::escape::escape_into(&mut escaped, language);
            self.out.tag(&escaped);
            self.out.tag("\"");
        }
        self.out.tag(">");
        self.out.text(literal);
        self.out.tag("</code></pre>");
        self.out.cr();
    }

    fn html_block(&mut self, node: &RedNode) {
        let text = normalize_newlines(&text_without_prefixes(self.source, node));
        // The reference implementation drops the trailing line endings and
        // the spaces that follow them.
        let mut end = text.len();
        while let Some(head) = text.get(..end).map(|t| t.trim_end_matches(' ')) {
            match head.strip_suffix('\n') {
                Some(shorter) => end = shorter.len(),
                None => break,
            }
        }
        let literal = text.get(..end).unwrap_or_default();
        self.out.cr();
        match self.options.raw_html {
            RawHtml::Passthrough => self.out.lit(literal),
            RawHtml::Escape => self.out.text(literal),
            RawHtml::Sanitize => self.out.lit(&sanitize_html(literal)),
        }
        self.out.cr();
    }

    fn list(&mut self, node: &RedNode) {
        let tight = node.flags().contains(NodeFlags::TIGHT_LIST);
        let first_marker = node
            .child_nodes()
            .find(|item| item.kind() == SyntaxKind::ListItem)
            .and_then(|item| child_of_kind(&item, SyntaxKind::ListMarker))
            .and_then(|marker| first_token(&marker));
        let ordered = first_marker
            .as_ref()
            .is_some_and(|token| token.kind() == TokenKind::Text);
        let open = match (&first_marker, ordered) {
            (Some(token), true) => match token_text(self.source, token).parse::<u64>() {
                Ok(start) if start != 1 => format!("<ol start=\"{start}\">"),
                _ => "<ol>".to_owned(),
            },
            _ => "<ul>".to_owned(),
        };
        self.out.cr();
        self.out.tag(&open);
        self.out.cr();
        for item in node
            .child_nodes()
            .filter(|n| n.kind() == SyntaxKind::ListItem)
        {
            self.list_item(&item, tight);
        }
        self.out.cr();
        self.out.tag(if ordered { "</ol>" } else { "</ul>" });
        self.out.cr();
    }

    fn list_item(&mut self, item: &RedNode, tight: bool) {
        self.out.tag("<li>");
        if let Some(checkbox) = child_of_kind(item, SyntaxKind::TaskCheckbox) {
            let checked = text_without_prefixes(self.source, &checkbox).contains(['x', 'X']);
            self.out.tag(if checked {
                "<input type=\"checkbox\" checked=\"\" disabled=\"\" /> "
            } else {
                "<input type=\"checkbox\" disabled=\"\" /> "
            });
        }
        self.render_blocks(item, tight);
        self.out.tag("</li>");
        self.out.cr();
    }
}
