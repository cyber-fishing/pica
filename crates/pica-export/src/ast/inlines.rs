//! Inline conversion. Inline structure is resolved through
//! `SyntaxTree::inline`; nothing here parses text.

use pica_buffer::TextSource;
use pica_markdown::{
    RedElement, RedNode, SyntaxKind, decode_reference, normalize_label, sanitize_html,
};
use serde_json::Value;

use super::image::is_allowed;
use super::node;
use super::text::{safe_url, words};
use super::{Converter, GlossaryExportMode, MAX_DEPTH, Note, RawHtmlPolicy};
use pica_markdown::cst::{
    child_of_kind, code_span_text, footnote_id, link_target, normalize_newlines, term_ref_parts,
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

    fn flush_plain(&mut self) {
        if !self.text.is_empty() {
            let text = std::mem::take(&mut self.text);
            self.out.extend(words(&text));
        }
    }

    fn finish_plain(mut self) -> Vec<Value> {
        self.flush_plain();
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
            return acc.finish_plain();
        }
        self.depth += 1;
        for child in children {
            match child {
                RedElement::Token(token) => acc.text(&token_text(self.source, token)),
                RedElement::Node(node) => self.inline_node(node, &mut acc),
            }
        }
        self.depth -= 1;
        self.flush_acc(&mut acc);
        drop_spaces_at_breaks(acc.out)
    }

    fn flush_acc(&mut self, acc: &mut Acc) {
        if acc.text.is_empty() {
            return;
        }
        let text = std::mem::take(&mut acc.text);
        if self.suppress_glossary
            || self.glossary.entries.is_empty()
            || self.glossary_mode == GlossaryExportMode::Plain
        {
            acc.out.extend(words(&text));
            return;
        }
        let matches = self.glossary.find_term_matches(&text);
        if matches.is_empty() {
            acc.out.extend(words(&text));
            return;
        }
        let mut cursor = 0;
        for m in matches {
            if m.start > cursor {
                acc.out.extend(words(&text[cursor..m.start]));
            }
            let matched = &text[m.start..m.end];
            self.emit_glossary_occurrence(m.entry_index, matched, &mut acc.out);
            cursor = m.end;
        }
        if cursor < text.len() {
            acc.out.extend(words(&text[cursor..]));
        }
    }

    fn push_inline(&mut self, acc: &mut Acc, value: Value) {
        self.flush_acc(acc);
        acc.out.push(value);
    }

    fn emit_glossary_occurrence(
        &mut self,
        entry_index: usize,
        display: &str,
        out: &mut Vec<Value>,
    ) {
        let Some(entry) = self.glossary.entries.get(entry_index).cloned() else {
            out.extend(words(display));
            return;
        };
        match self.glossary_mode {
            GlossaryExportMode::Plain => {
                let _ = self.record_glossary_ref(entry_index);
                out.extend(words(display));
            }
            GlossaryExportMode::Footnotes => {
                out.extend(words(display));
                // Do not mark a term footnote-emitted when it only appeared inside another
                // footnote where nested notes are suppressed, so the first body occurrence
                // still emits the glossary footnote.
                if !self.in_note && self.record_glossary_ref(entry_index) {
                    let mut note_inlines =
                        vec![node::strong(words(&entry.term)), node::str_(" — ")];
                    note_inlines.extend(words(&entry.definition));
                    out.push(node::note(vec![node::para(note_inlines)]));
                }
            }
            GlossaryExportMode::Appendix => {
                let _ = self.record_glossary_ref(entry_index);
                if self.suppress_glossary {
                    out.extend(words(display));
                } else {
                    out.push(node::span(
                        node::attr(
                            "",
                            &["pica-term"],
                            &[
                                ("title", &entry.definition),
                                ("data-term", &entry.term),
                                ("data-definition", &entry.definition),
                            ],
                        ),
                        words(display),
                    ));
                }
            }
        }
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
            SyntaxKind::Emphasis => {
                let inner = self.children_of(inline);
                self.push_inline(acc, node::emph(inner));
            }
            SyntaxKind::Strong => {
                let inner = self.children_of(inline);
                self.push_inline(acc, node::strong(inner));
            }
            SyntaxKind::Strikethrough => {
                let inner = self.children_of(inline);
                self.push_inline(acc, node::strikeout(inner));
            }
            SyntaxKind::Highlight => {
                let inner = self.children_of(inline);
                self.push_inline(acc, node::span(node::attr("", &["mark"], &[]), inner));
            }
            SyntaxKind::Superscript => {
                let inner = self.children_of(inline);
                self.push_inline(acc, node::superscript(inner));
            }
            SyntaxKind::Subscript => {
                let inner = self.children_of(inline);
                self.push_inline(acc, node::subscript(inner));
            }
            SyntaxKind::CodeSpan => {
                let literal = code_span_text(self.source, inline, self.in_cell);
                self.push_inline(acc, node::code(node::null_attr(), &literal));
            }
            SyntaxKind::InlineMath => {
                let body = child_of_kind(inline, SyntaxKind::MathBody)
                    .map(|body| text_without_prefixes(self.source, &body))
                    .unwrap_or_default();
                self.push_inline(acc, node::math(false, &normalize_newlines(&body)));
            }
            SyntaxKind::Link => {
                let target = link_target(self.source, self.tree, inline).unwrap_or_default();
                let prev = self.suppress_glossary;
                self.suppress_glossary = true;
                let text = self.link_text(inline);
                self.suppress_glossary = prev;
                let link = node::link(
                    node::null_attr(),
                    text,
                    &safe_url(&target.destination),
                    target.title.as_deref().unwrap_or_default(),
                );
                self.push_inline(acc, link);
            }
            SyntaxKind::Image => {
                let target = link_target(self.source, self.tree, inline).unwrap_or_default();
                let prev = self.suppress_glossary;
                self.suppress_glossary = true;
                let mut alt = self.link_text(inline);
                self.suppress_glossary = prev;
                let width_attr = strip_pandoc_alt_width_suffix(&mut alt);
                if is_allowed(&target.destination, self.images) {
                    let attr = match width_attr.as_deref() {
                        Some(w) => node::attr("", &[], &[("width", w)]),
                        None => node::null_attr(),
                    };
                    let img = node::image(
                        attr,
                        alt,
                        &target.destination,
                        target.title.as_deref().unwrap_or_default(),
                    );
                    self.push_inline(acc, img);
                } else {
                    // The alt text stands in for an image that must not load.
                    self.flush_acc(acc);
                    acc.out.extend(alt);
                }
            }
            SyntaxKind::Autolink => {
                let al = self.autolink(inline);
                self.push_inline(acc, al);
            }
            SyntaxKind::InlineHtml => {
                if self.policy == RawHtmlPolicy::Sanitize {
                    let raw = normalize_newlines(&text_without_prefixes(self.source, inline));
                    self.push_inline(acc, node::raw_inline("html", &sanitize_html(&raw)));
                }
            }
            SyntaxKind::FootnoteRef => self.footnote_ref(inline, acc),
            SyntaxKind::TermRef => {
                self.flush_acc(acc);
                if let Some(parts) = term_ref_parts(self.source, inline) {
                    if let Some((idx, _)) = self.glossary.lookup(&parts.term) {
                        self.emit_glossary_occurrence(idx, &parts.display, &mut acc.out);
                    } else {
                        acc.out.extend(words(&parts.display));
                    }
                } else {
                    let raw = text_without_prefixes(self.source, inline);
                    acc.text(&raw);
                }
            }
            SyntaxKind::Escape => {
                let raw = text_without_prefixes(self.source, inline);
                acc.text(raw.get(1..).unwrap_or_default());
            }
            SyntaxKind::CharacterReference => {
                let raw = text_without_prefixes(self.source, inline);
                acc.text(&decode_reference(&raw).unwrap_or(raw));
            }
            SyntaxKind::SoftBreak => self.push_inline(acc, node::soft_break()),
            SyntaxKind::HardBreak => self.push_inline(acc, node::line_break()),
            // Container prefixes are layout of the enclosing blocks.
            SyntaxKind::ContainerPrefix => {}
            _ => {
                let inner = self.children_of(inline);
                self.flush_acc(acc);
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
            self.push_inline(acc, node::superscript(words(&label)));
            return;
        }
        if !self.notes.contains_key(&key) {
            let note = self.convert_note(&definition);
            self.notes.insert(key.clone(), note);
        }
        let note_to_emit = match self.notes.get(&key) {
            Some(note) if self.note_bytes.saturating_add(note.bytes) <= self.max_note_bytes => {
                self.note_bytes += note.bytes;
                Some(node::note(note.blocks.clone()))
            }
            _ => None,
        };
        match note_to_emit {
            Some(note) => self.push_inline(acc, note),
            None => self.push_inline(acc, node::superscript(words(&label))),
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

fn parse_export_width_token(spec: &str) -> Option<String> {
    let trimmed = spec.trim();
    if let Some(pct_raw) = trimmed.strip_suffix('%') {
        let pct = pct_raw.trim().parse::<f32>().ok()?;
        if (10.0..=100.0).contains(&pct) {
            return Some(format!("{}%", pct.round() as u32));
        }
        return None;
    }
    let digits = trimmed.strip_suffix("px").unwrap_or(trimmed).trim();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let px = digits.parse::<u32>().ok()?;
    (64..=2400).contains(&px).then(|| format!("{px}px"))
}

/// Strips a trailing `|<width>` or `|<pct>%` resize modifier from a Pandoc `Image`
/// alt inline list (`![caption|480](...)`, `![caption | 480](...)`, `![caption|50 %](...)`,
/// or `![|50%](...)`), returning the CSS/Pandoc width attribute (`"480px"` or `"50%"`)
/// while keeping figure captions clean.
fn strip_pandoc_alt_width_suffix(alt: &mut Vec<Value>) -> Option<String> {
    let mut pipe_idx = None;
    for idx in (0..alt.len()).rev() {
        match node::tag_of(&alt[idx]) {
            Some("Space") => {}
            Some("Str") => {
                let s = alt[idx].get("c").and_then(Value::as_str)?;
                if s.contains('|') {
                    pipe_idx = Some(idx);
                    break;
                }
            }
            _ => break,
        }
    }
    let idx = pipe_idx?;
    let pipe_str = alt[idx].get("c").and_then(Value::as_str)?.to_owned();
    let (head, first_tail) = pipe_str.rsplit_once('|')?;
    let mut spec = first_tail.to_owned();
    for item in &alt[idx + 1..] {
        match node::tag_of(item) {
            Some("Space") => spec.push(' '),
            Some("Str") => {
                if let Some(s) = item.get("c").and_then(Value::as_str) {
                    spec.push_str(s);
                }
            }
            _ => return None,
        }
    }
    let width_attr = parse_export_width_token(&spec)?;
    alt.truncate(idx + 1);
    let clean_head = head.trim_end();
    if clean_head.is_empty() {
        alt.pop();
    } else {
        alt[idx] = node::str_(clean_head);
    }
    while alt.last().is_some_and(is_space) {
        alt.pop();
    }
    Some(width_attr)
}

#[cfg(test)]
mod tests {
    use pica_buffer::Rope;
    use pica_markdown::{DialectFlags, SyntaxTree};

    use crate::ast::{AstOptions, to_pandoc};

    #[test]
    fn image_alt_resize_spec_exports_pandoc_width_attr_without_caption_leak() {
        let md = "![架构图|480](arch.png)\n\n![流程图|50%](flow.png)\n";
        let rope = Rope::from(md);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let json = to_pandoc(&tree, &rope, &AstOptions::default()).to_json();
        assert!(
            json.contains(r#"["width","480px"]"#),
            "expected Pandoc Image attr width=480px in {json}"
        );
        assert!(
            json.contains(r#"["width","50%"]"#),
            "expected Pandoc Image attr width=50% in {json}"
        );
        assert!(
            !json.contains("|480") && !json.contains("|50%"),
            "width modifier must be stripped from exported caption inlines: {json}"
        );
        assert!(
            json.contains("架构图") && json.contains("流程图"),
            "clean caption text must remain preserved: {json}"
        );
    }
}
