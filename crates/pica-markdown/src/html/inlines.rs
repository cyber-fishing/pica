//! Inline HTML rendering (CommonMark §6).
//!
//! Recursion follows the nesting of inline nodes, which the inline parser
//! caps at a fixed depth.

use pica_buffer::TextSource;

use super::escape::{escape_into, normalize_newlines};
use super::{RawHtml, Renderer, UrlPolicy};
use crate::cst::{
    InlinePiece, child_of_kind, code_span_text, has_token, inline_pieces, strip_outer,
    text_without_prefixes,
};
use crate::html_safety::{is_safe_url, sanitize_html};
use crate::inline::{decode_reference, normalize_uri, unescape};
use crate::red::{RedElement, RedNode};
use crate::syntax_kind::{SyntaxKind, TokenKind};

/// The destination and title of a link or image.
struct Target {
    href: String,
    title: String,
}

fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    escape_into(&mut out, text);
    out
}

impl<S: TextSource + ?Sized> Renderer<'_, S> {
    /// Resolves and renders the inline content of a paragraph, heading or
    /// table cell.
    pub(super) fn inlines(&mut self, content: &RedNode) {
        let resolved = self.tree.inline(self.source, content);
        let children: Vec<RedElement> = resolved.children().collect();
        self.elements(&children);
    }

    fn elements(&mut self, children: &[RedElement]) {
        for piece in inline_pieces(self.source, children) {
            match piece {
                InlinePiece::Text(text) => self.out.text(&text),
                InlinePiece::Node(node) => self.inline_node(node),
            }
        }
    }

    fn children_of(&mut self, node: &RedNode) {
        let children: Vec<RedElement> = node.children().collect();
        self.elements(&children);
    }

    /// Renders the children of a node between its first and last child
    /// (the delimiters or brackets), which may be tokens or nodes.
    fn inner_children(&mut self, node: &RedNode) {
        let children: Vec<RedElement> = node.children().collect();
        if let Some(inner) = children.get(1..children.len().saturating_sub(1)) {
            self.elements(inner);
        }
    }

    fn wrapped(&mut self, node: &RedNode, name: &str) {
        self.out.tag(&format!("<{name}>"));
        let children: Vec<RedElement> = node
            .children()
            .filter(|child| {
                !matches!(child, RedElement::Node(n)
                    if matches!(n.kind(), SyntaxKind::OpenDelim | SyntaxKind::CloseDelim))
            })
            .collect();
        self.elements(&children);
        self.out.tag(&format!("</{name}>"));
    }

    fn inline_node(&mut self, node: &RedNode) {
        match node.kind() {
            SyntaxKind::Emphasis => self.wrapped(node, "em"),
            SyntaxKind::Strong => self.wrapped(node, "strong"),
            SyntaxKind::Strikethrough => self.wrapped(node, "del"),
            SyntaxKind::Superscript => self.wrapped(node, "sup"),
            SyntaxKind::Subscript => self.wrapped(node, "sub"),
            SyntaxKind::CodeSpan => self.code_span(node),
            SyntaxKind::InlineMath => {
                let body = child_of_kind(node, SyntaxKind::MathBody)
                    .map(|body| text_without_prefixes(self.source, &body))
                    .unwrap_or_default();
                self.out.tag("<span class=\"math inline\">");
                self.out.text(&normalize_newlines(&body));
                self.out.tag("</span>");
            }
            SyntaxKind::Link => self.link(node),
            SyntaxKind::Image => self.image(node),
            SyntaxKind::Autolink => self.autolink(node),
            SyntaxKind::InlineHtml => {
                let raw = normalize_newlines(&text_without_prefixes(self.source, node));
                match self.options.raw_html {
                    RawHtml::Passthrough => self.out.lit(&raw),
                    RawHtml::Escape => self.out.text(&raw),
                    RawHtml::Sanitize => self.out.lit(&sanitize_html(&raw)),
                }
            }
            SyntaxKind::FootnoteRef => {
                if !self.footnote_reference(node) {
                    let raw = text_without_prefixes(self.source, node);
                    self.out.text(&raw);
                }
            }
            SyntaxKind::Escape => {
                let raw = text_without_prefixes(self.source, node);
                self.out.text(raw.get(1..).unwrap_or_default());
            }
            SyntaxKind::CharacterReference => {
                let raw = text_without_prefixes(self.source, node);
                self.out.text(&decode_reference(&raw).unwrap_or(raw));
            }
            SyntaxKind::SoftBreak => self.out.lit("\n"),
            SyntaxKind::HardBreak => {
                self.out.tag("<br />");
                self.out.cr();
            }
            // Container prefixes are layout of the enclosing blocks.
            SyntaxKind::ContainerPrefix => {}
            _ => self.children_of(node),
        }
    }

    fn code_span(&mut self, node: &RedNode) {
        let literal = code_span_text(self.source, node, self.in_cell);
        self.out.tag("<code>");
        self.out.text(&literal);
        self.out.tag("</code>");
    }

    /// The destination and title of a link or image, from the node itself or
    /// from the link reference definition it refers to.
    fn target(&self, node: &RedNode, image: bool) -> Target {
        let raw = |kind| {
            child_of_kind(node, kind)
                .map(|child| normalize_newlines(&text_without_prefixes(self.source, &child)))
        };
        if has_token(node, TokenKind::OpenParen) {
            let destination = raw(SyntaxKind::Destination).unwrap_or_default();
            let destination = match destination.strip_prefix('<') {
                Some(inner) => inner.strip_suffix('>').unwrap_or(inner).to_owned(),
                None => destination,
            };
            return Target {
                href: self.checked_href(&unescape(&destination), image),
                title: raw(SyntaxKind::Title)
                    .map(|title| unescape(strip_outer(&title)))
                    .unwrap_or_default(),
            };
        }
        let label = match raw(SyntaxKind::RefLabel) {
            Some(label) if label.len() > 2 => strip_outer(&label).to_owned(),
            _ => child_of_kind(node, SyntaxKind::LinkText)
                .map(|text| {
                    strip_outer(&normalize_newlines(&text_without_prefixes(
                        self.source,
                        &text,
                    )))
                    .to_owned()
                })
                .unwrap_or_default(),
        };
        match self.tree.references().link(&label) {
            Some(definition) => Target {
                href: self.checked_href(&unescape(&definition.destination), image),
                title: definition
                    .title
                    .as_deref()
                    .map(unescape)
                    .unwrap_or_default(),
            },
            None => Target {
                href: String::new(),
                title: String::new(),
            },
        }
    }

    /// The attribute value for `destination` under the configured URL policy:
    /// the percent-encoded destination, or empty when the policy refuses it.
    fn checked_href(&self, destination: &str, image: bool) -> String {
        if self.options.urls == UrlPolicy::SafeOnly && !is_safe_url(destination, image) {
            return String::new();
        }
        normalize_uri(destination)
    }

    fn link(&mut self, node: &RedNode) {
        let target = self.target(node, false);
        let mut open = format!("<a href=\"{}\"", escaped(&target.href));
        if !target.title.is_empty() {
            open.push_str(&format!(" title=\"{}\"", escaped(&target.title)));
        }
        open.push('>');
        self.out.tag(&open);
        if let Some(text) = child_of_kind(node, SyntaxKind::LinkText) {
            self.inner_children(&text);
        }
        self.out.tag("</a>");
    }

    fn image(&mut self, node: &RedNode) {
        let target = self.target(node, true);
        if !self.out.suppressed() {
            self.out
                .lit(&format!("<img src=\"{}\" alt=\"", escaped(&target.href)));
        }
        self.out.enter_plain();
        if let Some(text) = child_of_kind(node, SyntaxKind::LinkText) {
            self.inner_children(&text);
        }
        self.out.leave_plain();
        if !self.out.suppressed() {
            if !target.title.is_empty() {
                self.out
                    .lit(&format!("\" title=\"{}", escaped(&target.title)));
            }
            self.out.lit("\" />");
        }
    }

    fn autolink(&mut self, node: &RedNode) {
        let raw = text_without_prefixes(self.source, node);
        let (text, href) = match raw.strip_prefix('<') {
            Some(inner) => {
                let inner = inner.strip_suffix('>').unwrap_or(inner);
                let href = if inner.contains(':') {
                    inner.to_owned()
                } else {
                    format!("mailto:{inner}")
                };
                (inner.to_owned(), href)
            }
            None => {
                let href = if raw
                    .get(..4)
                    .is_some_and(|head| head.eq_ignore_ascii_case("www."))
                {
                    format!("http://{raw}")
                } else if raw.contains("://") {
                    raw.clone()
                } else {
                    format!("mailto:{raw}")
                };
                (raw.clone(), href)
            }
        };
        let href = self.checked_href(&href, false);
        self.out.tag(&format!("<a href=\"{}\">", escaped(&href)));
        self.out.text(&text);
        self.out.tag("</a>");
    }
}
