//! Inline HTML rendering (CommonMark §6).
//!
//! Recursion follows the nesting of inline nodes, which the inline parser
//! caps at a fixed depth.

use pica_buffer::TextSource;

use super::escape::{escape_into, normalize_newlines};
use super::{RawHtml, Renderer, UrlPolicy};
use crate::cst::{
    InlinePiece, child_of_kind, code_span_text, inline_pieces, link_target, term_ref_parts,
    text_without_prefixes,
};
use crate::html_safety::{is_safe_url, sanitize_html};
use crate::inline::{decode_reference, normalize_uri};
use crate::red::{RedElement, RedNode};
use crate::syntax_kind::SyntaxKind;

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
                InlinePiece::Text(text) => self.render_prose_text(&text),
                InlinePiece::Node(node) => self.inline_node(node),
            }
        }
    }

    fn render_prose_text(&mut self, text: &str) {
        if self.in_link || self.glossary.entries.is_empty() {
            self.out.text(text);
            return;
        }
        let matches = self.glossary.find_term_matches(text);
        if matches.is_empty() {
            self.out.text(text);
            return;
        }
        let mut cursor = 0;
        for m in matches {
            if m.start > cursor {
                self.out.text(&text[cursor..m.start]);
            }
            let entry = &self.glossary.entries[m.entry_index];
            let title_attr = escaped(&entry.definition);
            self.out.tag(&format!(
                "<abbr class=\"pica-term\" title=\"{title_attr}\">"
            ));
            self.out.text(&text[m.start..m.end]);
            self.out.tag("</abbr>");
            cursor = m.end;
        }
        if cursor < text.len() {
            self.out.text(&text[cursor..]);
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
            SyntaxKind::Highlight => self.wrapped(node, "mark"),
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
            SyntaxKind::Link => {
                let prev = self.in_link;
                self.in_link = true;
                self.link(node);
                self.in_link = prev;
            }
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
            SyntaxKind::TermRef => {
                if let Some(parts) = term_ref_parts(self.source, node) {
                    if !self.in_link
                        && let Some((_, entry)) = self.glossary.lookup(&parts.term)
                    {
                        let title_attr = escaped(&entry.definition);
                        self.out.tag(&format!(
                            "<abbr class=\"pica-term\" title=\"{title_attr}\">"
                        ));
                        self.out.text(&parts.display);
                        self.out.tag("</abbr>");
                    } else {
                        self.out.text(&parts.display);
                    }
                } else {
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

    /// The destination and title of a link or image.
    fn target(&self, node: &RedNode, image: bool) -> Target {
        let resolved = link_target(self.source, self.tree, node).unwrap_or_default();
        Target {
            href: self.checked_href(&resolved.destination, image),
            title: resolved.title.unwrap_or_default(),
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
        let prev_out = std::mem::take(&mut self.out);
        self.out.enter_plain();
        if let Some(text) = child_of_kind(node, SyntaxKind::LinkText) {
            self.inner_children(&text);
        }
        self.out.leave_plain();
        let raw_alt = std::mem::replace(&mut self.out, prev_out).finish();
        if self.out.suppressed() {
            self.out.lit(&raw_alt);
            return;
        }
        let pica_ext = self.tree.dialect().callouts
            || self.tree.dialect().highlight
            || self.tree.dialect().glossary;
        let (clean_alt, width_style) = if pica_ext {
            split_pica_alt_width(&raw_alt)
        } else {
            (raw_alt.as_str(), None)
        };
        self.out.lit(&format!(
            "<img src=\"{}\" alt=\"{clean_alt}\"",
            escaped(&target.href)
        ));
        if let Some(width) = width_style {
            self.out.lit(&format!(" style=\"width:{width};\""));
        }
        if !target.title.is_empty() {
            self.out
                .lit(&format!(" title=\"{}\"", escaped(&target.title)));
        }
        self.out.lit(" />");
    }

    fn autolink(&mut self, node: &RedNode) {
        let raw = text_without_prefixes(self.source, node);
        let text = raw.strip_prefix('<').map_or(raw.as_str(), |inner| {
            inner.strip_suffix('>').unwrap_or(inner)
        });
        let href = link_target(self.source, self.tree, node)
            .map(|target| target.destination)
            .unwrap_or_default();
        let href = self.checked_href(&href, false);
        self.out.tag(&format!("<a href=\"{}\">", escaped(&href)));
        self.out.text(text);
        self.out.tag("</a>");
    }
}

fn split_pica_alt_width(alt: &str) -> (&str, Option<String>) {
    let Some((head, tail)) = alt.rsplit_once('|') else {
        return (alt, None);
    };
    let trimmed = tail.trim();
    let parsed = if let Some(pct_raw) = trimmed.strip_suffix('%') {
        pct_raw
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|pct| (10.0..=100.0).contains(pct))
            .map(|pct| format!("{}%", pct.round() as u32))
    } else {
        let digits = trimmed.strip_suffix("px").unwrap_or(trimmed).trim();
        (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
            .then(|| digits.parse::<u32>().ok())
            .flatten()
            .filter(|px| (64..=2400).contains(px))
            .map(|px| format!("{px}px"))
    };
    match parsed {
        Some(width) => (head.trim_end(), Some(width)),
        None => (alt, None),
    }
}
