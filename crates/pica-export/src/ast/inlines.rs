//! Inline conversion. Inline structure is resolved through
//! `SyntaxTree::inline`; nothing here parses text.

use pica_buffer::TextSource;
use pica_markdown::{
    RedElement, RedNode, SyntaxKind, TokenKind, decode_reference, normalize_label, sanitize_html,
    unescape,
};
use serde_json::Value;

use super::node;
use super::text::{safe_url, words};
use super::{Converter, MAX_DEPTH, MAX_NOTE_EXPANSIONS, RawHtmlPolicy, footnote_label};
use pica_markdown::cst::{
    child_of_kind, code_span_text, has_token, normalize_newlines, strip_outer,
    text_without_prefixes, token_text,
};

/// Collects inlines, merging adjacent text into one `Str` per word.
#[derive(Default)]
struct Acc {
    out: Vec<Value>,
    text: String,
}

impl Acc {
    fn text(&mut self, text: &str) {
        self.text.push_str(text);
    }

    fn flush(&mut self) {
        if !self.text.is_empty() {
            let text = std::mem::take(&mut self.text);
            self.out.extend(words(&text));
        }
    }

    fn push(&mut self, value: Value) {
        self.flush();
        self.out.push(value);
    }

    fn finish(mut self) -> Vec<Value> {
        self.flush();
        drop_spaces_at_breaks(self.out)
    }
}

fn is_break(value: &Value) -> bool {
    matches!(node::tag_of(value), Some("SoftBreak" | "LineBreak"))
}

fn is_space(value: &Value) -> bool {
    node::tag_of(value) == Some("Space")
}

/// Removes `Space` next to a line break: it is part of the break.
fn drop_spaces_at_breaks(inlines: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(inlines.len());
    for value in inlines {
        if is_space(&value) && out.last().is_some_and(is_break) {
            continue;
        }
        if is_break(&value) && out.last().is_some_and(is_space) {
            out.pop();
        }
        out.push(value);
    }
    out
}

/// Removes leading and trailing `Space`.
fn trim_spaces(mut inlines: Vec<Value>) -> Vec<Value> {
    while inlines.last().is_some_and(is_space) {
        inlines.pop();
    }
    let leading = inlines.iter().take_while(|value| is_space(value)).count();
    inlines.drain(..leading);
    inlines
}

impl<S: TextSource + ?Sized> Converter<'_, S> {
    /// The inlines of the `InlineContent` child of a paragraph, heading or
    /// cell.
    pub(super) fn block_inlines(&mut self, block: &RedNode) -> Vec<Value> {
        match child_of_kind(block, SyntaxKind::InlineContent) {
            Some(content) => self.content_inlines(&content),
            None => Vec::new(),
        }
    }

    /// Resolves and converts an `InlineContent` node.
    pub(super) fn content_inlines(&mut self, content: &RedNode) -> Vec<Value> {
        let resolved = self.tree.inline(self.source, content);
        let children: Vec<RedElement> = resolved.children().collect();
        trim_spaces(self.elements(&children))
    }

    fn elements(&mut self, children: &[RedElement]) -> Vec<Value> {
        let mut acc = Acc::default();
        if self.depth >= MAX_DEPTH {
            for child in children {
                match child {
                    RedElement::Token(token) => acc.text(&token_text(self.source, token)),
                    RedElement::Node(node) => {
                        acc.text(&text_without_prefixes(self.source, node));
                    }
                }
            }
            return acc.finish();
        }
        self.depth += 1;
        for (index, child) in children.iter().enumerate() {
            match child {
                RedElement::Token(token) => {
                    let mut text = token_text(self.source, token);
                    // A single space before a soft break belongs to the break.
                    let before_soft_break = matches!(
                        children.get(index + 1),
                        Some(RedElement::Node(next)) if next.kind() == SyntaxKind::SoftBreak
                    );
                    if before_soft_break && token.kind() == TokenKind::Whitespace {
                        if let Some(trimmed) = text.strip_suffix(' ') {
                            text.truncate(trimmed.len());
                        }
                    }
                    acc.text(&text);
                }
                RedElement::Node(node) => self.inline_node(node, &mut acc),
            }
        }
        self.depth -= 1;
        acc.finish()
    }

    /// The elements of `node` without its delimiters.
    fn children_of(&mut self, node: &RedNode) -> Vec<Value> {
        let children: Vec<RedElement> = node
            .children()
            .filter(|child| {
                !matches!(child, RedElement::Node(n)
                    if matches!(n.kind(), SyntaxKind::OpenDelim | SyntaxKind::CloseDelim))
            })
            .collect();
        self.elements(&children)
    }

    /// The elements between the first and last child (the brackets).
    fn inner_children(&mut self, node: &RedNode) -> Vec<Value> {
        let children: Vec<RedElement> = node.children().collect();
        match children.get(1..children.len().saturating_sub(1)) {
            Some(inner) => self.elements(inner),
            None => Vec::new(),
        }
    }

    fn inline_node(&mut self, inline: &RedNode, acc: &mut Acc) {
        match inline.kind() {
            SyntaxKind::Emphasis => acc.push(node::emph(self.children_of(inline))),
            SyntaxKind::Strong => acc.push(node::strong(self.children_of(inline))),
            SyntaxKind::Strikethrough => acc.push(node::strikeout(self.children_of(inline))),
            SyntaxKind::Superscript => acc.push(node::superscript(self.children_of(inline))),
            SyntaxKind::Subscript => acc.push(node::subscript(self.children_of(inline))),
            SyntaxKind::CodeSpan => {
                let literal = code_span_text(self.source, inline, self.in_cell);
                acc.push(node::code(node::null_attr(), &literal));
            }
            SyntaxKind::InlineMath => {
                let body = child_of_kind(inline, SyntaxKind::MathBody)
                    .map(|body| text_without_prefixes(self.source, &body))
                    .unwrap_or_default();
                acc.push(node::math(false, &normalize_newlines(&body)));
            }
            SyntaxKind::Link => {
                let (url, title) = self.target(inline);
                let text = self.link_text(inline);
                acc.push(node::link(
                    node::null_attr(),
                    text,
                    &safe_url(&url, false),
                    &title,
                ));
            }
            SyntaxKind::Image => {
                let (url, title) = self.target(inline);
                let alt = self.link_text(inline);
                acc.push(node::image(
                    node::null_attr(),
                    alt,
                    &safe_url(&url, true),
                    &title,
                ));
            }
            SyntaxKind::Autolink => acc.push(self.autolink(inline)),
            SyntaxKind::InlineHtml => {
                if self.policy == RawHtmlPolicy::Sanitize {
                    let raw = normalize_newlines(&text_without_prefixes(self.source, inline));
                    acc.push(node::raw_inline("html", &sanitize_html(&raw)));
                }
            }
            SyntaxKind::FootnoteRef => self.footnote_ref(inline, acc),
            SyntaxKind::Escape => {
                let raw = text_without_prefixes(self.source, inline);
                acc.text(raw.get(1..).unwrap_or_default());
            }
            SyntaxKind::CharacterReference => {
                let raw = text_without_prefixes(self.source, inline);
                acc.text(&decode_reference(&raw).unwrap_or(raw));
            }
            SyntaxKind::SoftBreak => acc.push(node::soft_break()),
            SyntaxKind::HardBreak => acc.push(node::line_break()),
            // Container prefixes are layout of the enclosing blocks.
            SyntaxKind::ContainerPrefix => {}
            _ => {
                let inner = self.children_of(inline);
                acc.flush();
                acc.out.extend(inner);
            }
        }
    }

    fn link_text(&mut self, inline: &RedNode) -> Vec<Value> {
        match child_of_kind(inline, SyntaxKind::LinkText) {
            Some(text) => self.inner_children(&text),
            None => Vec::new(),
        }
    }

    /// The destination and title of a link or image, from the node itself or
    /// from the link reference definition it refers to.
    fn target(&self, inline: &RedNode) -> (String, String) {
        let raw = |kind| {
            child_of_kind(inline, kind)
                .map(|child| normalize_newlines(&text_without_prefixes(self.source, &child)))
        };
        if has_token(inline, TokenKind::OpenParen) {
            let destination = raw(SyntaxKind::Destination).unwrap_or_default();
            let destination = match destination.strip_prefix('<') {
                Some(inner) => inner.strip_suffix('>').unwrap_or(inner).to_owned(),
                None => destination,
            };
            let title = raw(SyntaxKind::Title)
                .map(|title| unescape(strip_outer(&title)))
                .unwrap_or_default();
            return (unescape(&destination), title);
        }
        let label = match raw(SyntaxKind::RefLabel) {
            Some(label) if label.len() > 2 => strip_outer(&label).to_owned(),
            _ => child_of_kind(inline, SyntaxKind::LinkText)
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
            Some(definition) => (
                unescape(&definition.destination),
                definition
                    .title
                    .as_deref()
                    .map(unescape)
                    .unwrap_or_default(),
            ),
            None => (String::new(), String::new()),
        }
    }

    fn autolink(&self, inline: &RedNode) -> Value {
        let raw = text_without_prefixes(self.source, inline);
        let (text, url, class) = match raw.strip_prefix('<') {
            Some(inner) => {
                let inner = inner.strip_suffix('>').unwrap_or(inner);
                if inner.contains(':') {
                    (inner.to_owned(), inner.to_owned(), "uri")
                } else {
                    (inner.to_owned(), format!("mailto:{inner}"), "email")
                }
            }
            None if raw
                .get(..4)
                .is_some_and(|head| head.eq_ignore_ascii_case("www.")) =>
            {
                (raw.clone(), format!("http://{raw}"), "uri")
            }
            None if raw.contains("://") => (raw.clone(), raw.clone(), "uri"),
            None => (raw.clone(), format!("mailto:{raw}"), "email"),
        };
        node::link(
            node::attr("", &[class], &[]),
            vec![node::str_(&text)],
            &safe_url(&url, false),
            "",
        )
    }

    /// A footnote reference embeds the blocks of its definition. References
    /// to unknown ids, to a footnote that is being expanded, or beyond the
    /// expansion budget stay as literal `[^id]` text.
    fn footnote_ref(&mut self, inline: &RedNode, acc: &mut Acc) {
        let label = footnote_label(self.source, inline);
        let key = normalize_label(&label);
        let definition = self.footnotes.get(&key).cloned();
        match definition {
            Some(definition)
                if !self.expanding.contains(&key) && self.expansions < MAX_NOTE_EXPANSIONS =>
            {
                self.expansions += 1;
                self.expanding.push(key);
                let blocks = self.blocks(&definition, false);
                self.expanding.pop();
                acc.push(node::note(blocks));
            }
            _ => acc.text(&format!("[^{label}]")),
        }
    }
}
