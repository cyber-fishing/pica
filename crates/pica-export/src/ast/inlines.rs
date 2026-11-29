//! Inline conversion. Inline structure is resolved through
//! `SyntaxTree::inline`; nothing here parses text.

use pica_buffer::TextSource;
use pica_markdown::{
    RedElement, RedNode, SyntaxKind, TokenKind, decode_reference, normalize_label, sanitize_html,
};
use serde_json::Value;

use super::image::is_allowed;
use super::node;
use super::text::{safe_url, words};
use super::{Converter, MAX_DEPTH, Note, RawHtmlPolicy};
use pica_markdown::cst::{
    child_of_kind, code_span_text, footnote_id, link_target, normalize_newlines,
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
                    if before_soft_break
                        && token.kind() == TokenKind::Whitespace
                        && let Some(trimmed) = text.strip_suffix(' ')
                    {
                        text.truncate(trimmed.len());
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
                let target = link_target(self.source, self.tree, inline).unwrap_or_default();
                let text = self.link_text(inline);
                acc.push(node::link(
                    node::null_attr(),
                    text,
                    &safe_url(&target.destination),
                    target.title.as_deref().unwrap_or_default(),
                ));
            }
            SyntaxKind::Image => {
                let target = link_target(self.source, self.tree, inline).unwrap_or_default();
                let alt = self.link_text(inline);
                if is_allowed(&target.destination, self.images) {
                    acc.push(node::image(
                        node::null_attr(),
                        alt,
                        &target.destination,
                        target.title.as_deref().unwrap_or_default(),
                    ));
                } else {
                    // The alt text stands in for an image that must not load.
                    acc.flush();
                    acc.out.extend(alt);
                }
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

    fn autolink(&self, inline: &RedNode) -> Value {
        let raw = text_without_prefixes(self.source, inline);
        let text = raw.strip_prefix('<').map_or(raw.as_str(), |inner| {
            inner.strip_suffix('>').unwrap_or(inner)
        });
        let destination = link_target(self.source, self.tree, inline)
            .map(|target| target.destination)
            .unwrap_or_default();
        let class = if destination != text && destination.starts_with("mailto:") {
            "email"
        } else {
            "uri"
        };
        node::link(
            node::attr("", &[class], &[]),
            vec![node::str_(text)],
            &safe_url(&destination),
            "",
        )
    }

    /// A footnote reference embeds the blocks of its definition, converted
    /// once and reused. A reference to an unknown id stays literal `[^id]`
    /// text. A reference inside a footnote body, or one that would push the
    /// emitted note content past the budget, becomes a plain superscript
    /// marker.
    fn footnote_ref(&mut self, inline: &RedNode, acc: &mut Acc) {
        let label = footnote_id(self.source, inline).unwrap_or_default();
        let key = normalize_label(&label);
        let Some(definition) = self.footnotes.get(&key).cloned() else {
            acc.text(&format!("[^{label}]"));
            return;
        };
        if self.in_note {
            acc.push(node::superscript(words(&label)));
            return;
        }
        if !self.notes.contains_key(&key) {
            let note = self.convert_note(&definition);
            self.notes.insert(key.clone(), note);
        }
        match self.notes.get(&key) {
            Some(note) if self.note_bytes.saturating_add(note.bytes) <= self.max_note_bytes => {
                self.note_bytes += note.bytes;
                acc.push(node::note(note.blocks.clone()));
            }
            _ => acc.push(node::superscript(words(&label))),
        }
    }

    /// Converts a footnote definition in a clean context: top level, outside
    /// table cells, with nested references left as markers.
    fn convert_note(&mut self, definition: &RedNode) -> Note {
        let saved = (self.depth, self.in_cell, self.in_note);
        (self.depth, self.in_cell, self.in_note) = (0, false, true);
        let blocks = self.blocks(definition, false);
        (self.depth, self.in_cell, self.in_note) = saved;
        let bytes = serde_json::to_string(&blocks).map_or(usize::MAX, |json| json.len());
        Note { blocks, bytes }
    }
}
