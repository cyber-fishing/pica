//! Conversion from standard CommonMark CST nodes to Pica's native blocks.
//!
//! Unsupported nodes become raw Markdown records so native rendering never
//! requires dropping or inventing source content.

use gpui::SharedString;
use uuid::Uuid;

use super::super::image::{
    ImageReferenceDefinition, ImageReferenceDefinitions, normalize_reference_label,
};
use super::super::inline::{InlineFragment, InlineLink, InlineStyle, InlineTextTree};
use super::super::link::{LinkReferenceDefinition, LinkReferenceDefinitions};
use super::{CommonMarkDocument, CommonMarkNode, CommonMarkNodeKind};
use crate::components::{BlockKind, BlockRecord, HtmlSafetyClass};

/// Native block forest plus document-wide registries that are not visible blocks.
#[derive(Debug)]
pub(crate) struct NativeBlockDocument {
    /// Flat pre-order records; `parent` and `content` retain the hierarchy.
    pub(crate) blocks: Vec<BlockRecord>,
    /// Ordered root record identities.
    pub(crate) roots: Vec<Uuid>,
    /// First-seen CommonMark link definitions.
    pub(crate) link_references: LinkReferenceDefinitions,
    /// The same definitions made available to standalone/reference images.
    pub(crate) image_references: ImageReferenceDefinitions,
}

/// Converts the standard CST into native records without reinterpreting Markdown.
pub(crate) fn to_native_document(
    source: &str,
    document: &CommonMarkDocument,
) -> NativeBlockDocument {
    let mut adapter = NativeAdapter {
        source,
        output: NativeBlockDocument {
            blocks: Vec::new(),
            roots: Vec::new(),
            link_references: LinkReferenceDefinitions::new(),
            image_references: ImageReferenceDefinitions::new(),
        },
    };
    adapter.collect_references(&document.root.children);
    adapter.output.roots = adapter.append_nodes(&document.root.children, None);
    adapter.output
}

struct NativeAdapter<'a> {
    source: &'a str,
    output: NativeBlockDocument,
}

impl NativeAdapter<'_> {
    fn append_nodes(&mut self, nodes: &[CommonMarkNode], parent: Option<Uuid>) -> Vec<Uuid> {
        let mut ids = Vec::new();
        let mut index = 0;
        while index < nodes.len() {
            if parent.is_none()
                && index > 0
                && lists_merge_when_serialized(&nodes[index - 1], &nodes[index])
            {
                ids.push(self.push_record(
                    BlockRecord::raw_markdown(native_block_source(self.source, &nodes[index])),
                    None,
                ));
                index += 1;
                continue;
            }
            if parent.is_none() && nodes[index].kind == CommonMarkNodeKind::BlankLine {
                let start = index;
                while index < nodes.len() && nodes[index].kind == CommonMarkNodeKind::BlankLine {
                    index += 1;
                }
                let previous_is_list = ids.last().is_some_and(|id| {
                    self.output
                        .blocks
                        .iter()
                        .find(|record| record.id == *id)
                        .is_some_and(|record| record.kind.is_list_item())
                });
                let next_is_list = nodes
                    .get(index)
                    .is_some_and(|node| matches!(node.kind, CommonMarkNodeKind::List { .. }));
                let preserved =
                    if ids.is_empty() || index == nodes.len() || (previous_is_list && next_is_list)
                    {
                        index - start
                    } else {
                        (index - start).saturating_sub(1)
                    };
                for _ in 0..preserved {
                    ids.push(self.push_record(BlockRecord::paragraph(""), parent));
                }
                continue;
            }
            ids.extend(self.append_node(&nodes[index], parent));
            index += 1;
        }
        ids
    }

    fn append_node(&mut self, node: &CommonMarkNode, parent: Option<Uuid>) -> Vec<Uuid> {
        if parent.is_none() && requires_root_raw_fallback(self.source, node) {
            return vec![self.push_record(
                BlockRecord::raw_markdown(native_block_source(self.source, node)),
                None,
            )];
        }
        if parent.is_some()
            && matches!(
                node.kind,
                CommonMarkNodeKind::Heading { .. } | CommonMarkNodeKind::ThematicBreak
            )
        {
            return vec![self.push_record(
                BlockRecord::raw_markdown(native_block_source(self.source, node)),
                parent,
            )];
        }
        match &node.kind {
            CommonMarkNodeKind::BlankLine => Vec::new(),
            CommonMarkNodeKind::LinkReferenceDefinition { .. } => vec![self.push_record(
                BlockRecord::raw_markdown(native_block_source(self.source, node)),
                parent,
            )],
            CommonMarkNodeKind::List { ordered, .. } => {
                let mut ids = Vec::new();
                for (index, item) in node.children.iter().enumerate() {
                    if let Some(id) = self.append_list_item(item, *ordered, parent) {
                        ids.push(id);
                    }
                    if index + 1 < node.children.len() {
                        for _ in 0..trailing_blank_lines(self.source, item) {
                            ids.push(self.push_record(BlockRecord::paragraph(""), parent));
                        }
                    }
                }
                ids
            }
            CommonMarkNodeKind::BlockQuote => {
                let mut title = InlineTextTree::default();
                let mut child_start = 0;
                let mut first_title_paragraph = true;
                for (index, child) in node.children.iter().enumerate() {
                    match child.kind {
                        CommonMarkNodeKind::BlankLine => {}
                        CommonMarkNodeKind::Paragraph => {
                            if !first_title_paragraph {
                                title.append_tree(InlineTextTree::plain("\n\n"));
                            }
                            title.append_tree(inline_tree(self.source, &child.children));
                            first_title_paragraph = false;
                            child_start = index + 1;
                        }
                        _ => {
                            child_start = index;
                            break;
                        }
                    }
                }
                let has_title = !title.fragments.is_empty();
                let id = self.push_record(BlockRecord::new(BlockKind::Quote, title), parent);
                let children =
                    self.append_quote_children(&node.children[child_start..], id, has_title);
                self.set_children(id, children);
                vec![id]
            }
            CommonMarkNodeKind::Paragraph
            | CommonMarkNodeKind::Heading { .. }
            | CommonMarkNodeKind::ThematicBreak
            | CommonMarkNodeKind::FencedCodeBlock
            | CommonMarkNodeKind::IndentedCodeBlock => self
                .native_leaf(node)
                .map(|record| self.push_record(record, parent))
                .into_iter()
                .collect(),
            CommonMarkNodeKind::HtmlBlock => {
                let raw = content_text(self.source, &node.children);
                // Native HTML records store source lines without the block's final
                // line ending, matching the existing importer and safety parser.
                let html_source = without_final_line_ending(raw.clone());
                let trimmed = html_source.trim();
                let record = if trimmed.starts_with("<!--") && trimmed.ends_with("-->") {
                    BlockRecord::comment(html_source)
                } else {
                    let record = BlockRecord::html(html_source.clone());
                    if record
                        .html
                        .as_ref()
                        .is_some_and(|html| html.safety == HtmlSafetyClass::Semantic)
                    {
                        record
                    } else {
                        BlockRecord::raw_markdown(html_source)
                    }
                };
                vec![self.push_record(record, parent)]
            }
            _ => vec![self.push_record(
                BlockRecord::raw_markdown(native_block_source(self.source, node)),
                parent,
            )],
        }
    }

    fn append_quote_children(
        &mut self,
        nodes: &[CommonMarkNode],
        parent: Uuid,
        has_title: bool,
    ) -> Vec<Uuid> {
        let mut ids = Vec::new();
        let mut index = 0;
        while index < nodes.len() {
            if nodes[index].kind == CommonMarkNodeKind::BlankLine {
                let start = index;
                while index < nodes.len() && nodes[index].kind == CommonMarkNodeKind::BlankLine {
                    index += 1;
                }
                if has_title || !ids.is_empty() {
                    for _ in start..index {
                        ids.push(self.push_record(BlockRecord::paragraph(""), Some(parent)));
                    }
                }
                continue;
            }
            ids.extend(self.append_node(&nodes[index], Some(parent)));
            index += 1;
        }
        ids
    }

    fn append_list_item(
        &mut self,
        node: &CommonMarkNode,
        ordered: bool,
        parent: Option<Uuid>,
    ) -> Option<Uuid> {
        if node.kind != CommonMarkNodeKind::ListItem {
            return None;
        }
        let first_content = node
            .children
            .iter()
            .position(|child| child.kind != CommonMarkNodeKind::BlankLine);
        let first_paragraph = first_content
            .filter(|index| node.children[*index].kind == CommonMarkNodeKind::Paragraph);
        let title = first_paragraph
            .map(|index| inline_tree(self.source, &node.children[index].children))
            .unwrap_or_default();
        let kind = if ordered {
            BlockKind::NumberedListItem
        } else {
            BlockKind::BulletedListItem
        };
        let id = self.push_record(BlockRecord::new(kind, title), parent);
        let mut children = Vec::new();
        let mut pending_blank_lines = 0usize;
        for (index, child) in node.children.iter().enumerate() {
            if Some(index) == first_paragraph {
                continue;
            }
            if child.kind == CommonMarkNodeKind::BlankLine {
                pending_blank_lines += 1;
                continue;
            }

            if first_paragraph.is_some() || !children.is_empty() {
                // DocumentTree inserts one blank line before a nonempty child
                // paragraph itself. Other child kinds need explicit empty
                // paragraphs to retain the list's loose/tight semantics.
                let automatic_separator = usize::from(child.kind == CommonMarkNodeKind::Paragraph);
                for _ in 0..pending_blank_lines.saturating_sub(automatic_separator) {
                    children.push(self.push_record(BlockRecord::paragraph(""), Some(id)));
                }
            }
            pending_blank_lines = 0;
            children.extend(self.append_node(child, Some(id)));
        }
        self.set_children(id, children);
        Some(id)
    }

    fn native_leaf(&self, node: &CommonMarkNode) -> Option<BlockRecord> {
        let (kind, title) = match &node.kind {
            CommonMarkNodeKind::Paragraph => (
                BlockKind::Paragraph,
                inline_tree(self.source, &node.children),
            ),
            CommonMarkNodeKind::Heading { level } => (
                BlockKind::Heading { level: *level },
                inline_tree(self.source, &node.children),
            ),
            CommonMarkNodeKind::ThematicBreak => (BlockKind::Separator, InlineTextTree::default()),
            CommonMarkNodeKind::FencedCodeBlock => {
                let language = node.info.and_then(|span| {
                    let decoded =
                        super::decode_backslash_escapes_and_entities(&self.source[span.range()]);
                    decoded.split_whitespace().next().map(SharedString::from)
                });
                (
                    BlockKind::CodeBlock { language },
                    InlineTextTree::plain(fenced_code_text(self.source, &node.children)),
                )
            }
            CommonMarkNodeKind::IndentedCodeBlock => (
                BlockKind::CodeBlock { language: None },
                InlineTextTree::plain(without_final_line_ending(content_text(
                    self.source,
                    &node.children,
                ))),
            ),
            _ => return None,
        };
        Some(BlockRecord::new(kind, title))
    }

    fn push_record(&mut self, mut record: BlockRecord, parent: Option<Uuid>) -> Uuid {
        record.parent = parent;
        let id = record.id;
        self.output.blocks.push(record);
        id
    }

    fn set_children(&mut self, id: Uuid, children: Vec<Uuid>) {
        let record = self
            .output
            .blocks
            .iter_mut()
            .find(|record| record.id == id)
            .expect("adapter record must exist");
        record.content = children;
    }

    fn collect_references(&mut self, nodes: &[CommonMarkNode]) {
        for node in nodes {
            if let CommonMarkNodeKind::LinkReferenceDefinition {
                label,
                destination,
                title,
            } = node.kind
            {
                let source_label = &self.source[label.range()];
                if let Some(normalized) = normalize_reference_label(source_label) {
                    let destination = decoded_span(self.source, destination);
                    let title = title.map(|span| decoded_span(self.source, span));
                    self.output
                        .link_references
                        .entry(normalized.clone())
                        .or_insert_with(|| LinkReferenceDefinition {
                            destination: destination.clone(),
                            title: title.clone(),
                        });
                    self.output
                        .image_references
                        .entry(normalized)
                        .or_insert_with(|| ImageReferenceDefinition {
                            src: destination,
                            title,
                        });
                }
            }
            self.collect_references(&node.children);
        }
    }
}

/// Preserves a complete root when a descendant has semantics the native tree
/// cannot serialize. Local fallback could retain outer container prefixes in
/// its source span and duplicate them during serialization.
fn requires_root_raw_fallback(source: &str, node: &CommonMarkNode) -> bool {
    requires_root_raw_fallback_inner(source, node, false)
}

fn requires_root_raw_fallback_inner(
    source: &str,
    node: &CommonMarkNode,
    inside_style: bool,
) -> bool {
    let is_style = matches!(
        node.kind,
        CommonMarkNodeKind::Emphasis | CommonMarkNodeKind::Strong
    );
    if inside_style
        && (is_style
            || matches!(
                node.kind,
                CommonMarkNodeKind::Link(_) | CommonMarkNodeKind::Autolink
            ))
    {
        return true;
    }
    if matches!(
        node.kind,
        CommonMarkNodeKind::CodeSpan
            | CommonMarkNodeKind::RawHtml
            | CommonMarkNodeKind::Autolink
            | CommonMarkNodeKind::Image(_)
    ) {
        return false;
    }
    if inline_source_requires_raw(source, node)
        || link_requires_raw(source, node)
        || multiline_heading_requires_raw(node)
        || paragraph_line_requires_raw(source, node)
    {
        return true;
    }
    if let CommonMarkNodeKind::List { ordered, start, .. } = &node.kind
        && *ordered
        && *start != 1
    {
        return true;
    }
    if matches!(node.kind, CommonMarkNodeKind::List { ordered: true, .. })
        && node.children.iter().any(list_item_has_extra_content)
    {
        return true;
    }
    if matches!(node.kind, CommonMarkNodeKind::List { .. })
        && node
            .children
            .iter()
            .any(list_item_lacks_title_with_extra_content)
    {
        return true;
    }
    if node
        .children
        .windows(2)
        .any(|nodes| lists_merge_when_serialized(&nodes[0], &nodes[1]))
    {
        return true;
    }
    if node.kind == CommonMarkNodeKind::FencedCodeBlock {
        let content = content_text(source, &node.children);
        if !content.is_empty() && without_final_line_ending(content).is_empty() {
            return true;
        }
    }
    let inside_style = inside_style || is_style;
    node.children
        .iter()
        .any(|child| requires_root_raw_fallback_inner(source, child, inside_style))
}

fn inline_source_requires_raw(source: &str, node: &CommonMarkNode) -> bool {
    match &node.kind {
        CommonMarkNodeKind::Text => {
            if node.span.start > 0 && source[..node.span.start].ends_with('\\') {
                let escaped = source[node.span.range()].chars().next();
                return escaped.is_some_and(|ch| !matches!(ch, '\\' | '*' | '_' | '~' | '^' | '`'));
            }
        }
        CommonMarkNodeKind::Entity(decoded)
            if decoded.chars().any(|ch| {
                matches!(
                    ch,
                    '\n' | '\r' | '\t' | '#' | '"' | '[' | ']' | '<' | '>' | '!'
                )
            }) =>
        {
            return true;
        }
        _ => {}
    }
    false
}

fn link_requires_raw(source: &str, node: &CommonMarkNode) -> bool {
    let CommonMarkNodeKind::Link(data) = &node.kind else {
        return false;
    };
    if node.children.is_empty() || contains_image(node) {
        return true;
    }
    if source[node.span.range()].contains('\\') {
        return true;
    }
    data.reference.is_none()
        && source[data.destination.range()]
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, '(' | ')' | '<' | '>'))
}

fn contains_image(node: &CommonMarkNode) -> bool {
    matches!(node.kind, CommonMarkNodeKind::Image(_)) || node.children.iter().any(contains_image)
}

fn multiline_heading_requires_raw(node: &CommonMarkNode) -> bool {
    matches!(node.kind, CommonMarkNodeKind::Heading { .. }) && contains_inline_break(node)
}

fn contains_inline_break(node: &CommonMarkNode) -> bool {
    matches!(
        node.kind,
        CommonMarkNodeKind::SoftBreak | CommonMarkNodeKind::HardBreak
    ) || node.children.iter().any(contains_inline_break)
}

fn paragraph_line_requires_raw(source: &str, node: &CommonMarkNode) -> bool {
    if node.kind != CommonMarkNodeKind::Paragraph {
        return false;
    }
    node.children.iter().enumerate().any(|(index, child)| {
        if child.kind != CommonMarkNodeKind::Text
            || (index > 0
                && !matches!(
                    node.children[index - 1].kind,
                    CommonMarkNodeKind::SoftBreak | CommonMarkNodeKind::HardBreak
                ))
        {
            return false;
        }
        let text = &source[child.span.range()];
        let trimmed = text.trim_end_matches([' ', '\t']);
        let hashes = text.chars().take_while(|ch| *ch == '#').count();
        let atx_heading = (1..=6).contains(&hashes)
            && text[hashes..]
                .chars()
                .next()
                .is_none_or(|ch| matches!(ch, ' ' | '\t'));
        let setext_or_break =
            !trimmed.is_empty() && trimmed.chars().all(|ch| matches!(ch, '-' | '_' | '='));
        let unordered_list = matches!(text, "-" | "+" | "*")
            || text.starts_with("- ")
            || text.starts_with("+ ")
            || text.starts_with("* ");
        let digits = text.chars().take_while(|ch| ch.is_ascii_digit()).count();
        let ordered_list = digits > 0
            && text[digits..]
                .chars()
                .next()
                .is_some_and(|ch| matches!(ch, '.' | ')'))
            && text[digits + 1..]
                .chars()
                .next()
                .is_none_or(|ch| matches!(ch, ' ' | '\t'));
        atx_heading
            || setext_or_break
            || unordered_list
            || ordered_list
            || text == ">"
            || text.starts_with("> ")
    })
}

fn lists_merge_when_serialized(first: &CommonMarkNode, second: &CommonMarkNode) -> bool {
    match (&first.kind, &second.kind) {
        (
            CommonMarkNodeKind::List { ordered: first, .. },
            CommonMarkNodeKind::List {
                ordered: second, ..
            },
        ) => first == second,
        _ => false,
    }
}

fn list_item_lacks_title_with_extra_content(item: &CommonMarkNode) -> bool {
    let Some(first) = item
        .children
        .iter()
        .position(|child| child.kind != CommonMarkNodeKind::BlankLine)
    else {
        return false;
    };
    if item.children[first].kind == CommonMarkNodeKind::Paragraph {
        return false;
    }
    item.children[first + 1..]
        .iter()
        .any(|child| child.kind != CommonMarkNodeKind::BlankLine)
}

fn list_item_has_extra_content(item: &CommonMarkNode) -> bool {
    let first_content = item
        .children
        .iter()
        .position(|child| child.kind != CommonMarkNodeKind::BlankLine);
    let first_paragraph =
        first_content.filter(|index| item.children[*index].kind == CommonMarkNodeKind::Paragraph);
    item.children.iter().enumerate().any(|(index, child)| {
        child.kind != CommonMarkNodeKind::BlankLine && Some(index) != first_paragraph
    })
}

/// Converts inline CST structure directly into styled native fragments.
fn inline_tree(source: &str, children: &[CommonMarkNode]) -> InlineTextTree {
    let mut fragments = Vec::new();
    append_inline(
        source,
        children,
        InlineStyle::default(),
        None,
        &mut fragments,
    );
    InlineTextTree::from_fragments(fragments)
}

fn append_inline(
    source: &str,
    children: &[CommonMarkNode],
    style: InlineStyle,
    link: Option<InlineLink>,
    fragments: &mut Vec<InlineFragment>,
) {
    for child in children {
        match &child.kind {
            CommonMarkNodeKind::Text => {
                push_fragment(fragments, &source[child.span.range()], style, link.clone());
            }
            CommonMarkNodeKind::RawHtml => {
                push_source_preserving(fragments, &source[child.span.range()], style, link.clone());
            }
            CommonMarkNodeKind::VirtualSpaces(count) => {
                let spaces = " ".repeat(*count);
                push_fragment(fragments, &spaces, style, link.clone());
            }
            CommonMarkNodeKind::Entity(decoded) => {
                push_fragment(fragments, decoded, style, link.clone());
            }
            CommonMarkNodeKind::SoftBreak => {
                push_fragment(fragments, "\n", style, link.clone());
            }
            CommonMarkNodeKind::HardBreak => {
                let raw = &source[child.span.range()];
                if raw.starts_with('\\') {
                    push_source_preserving(fragments, raw, style, link.clone());
                } else {
                    push_fragment(fragments, raw, style, link.clone());
                }
            }
            CommonMarkNodeKind::CodeSpan => {
                let content = normalize_code_span(source, &child.children);
                push_fragment(fragments, &content, style.with_code(), link.clone());
            }
            CommonMarkNodeKind::Emphasis => append_inline(
                source,
                &child.children,
                style.with_italic(),
                link.clone(),
                fragments,
            ),
            CommonMarkNodeKind::Strong => append_inline(
                source,
                &child.children,
                style.with_bold(),
                link.clone(),
                fragments,
            ),
            CommonMarkNodeKind::Link(data) => {
                let destination = decoded_span(source, data.destination);
                let native_link = if let Some(reference) = data.reference {
                    InlineLink::Reference {
                        label: source[reference.range()].to_owned(),
                        destination,
                    }
                } else {
                    InlineLink::Inline {
                        destination,
                        title: data.title.map(|title| decoded_span(source, title)),
                    }
                };
                append_inline(source, &child.children, style, Some(native_link), fragments);
            }
            CommonMarkNodeKind::Autolink => {
                let target = child
                    .info
                    .map(|span| &source[span.range()])
                    .unwrap_or_default()
                    .to_owned();
                let link = Some(InlineLink::Autolink { target });
                for content in &child.children {
                    if content.children.is_empty() {
                        // Autolink labels are literal URI/email text, not Markdown
                        // delimiter runs. Escaping them again changes the target.
                        push_source_preserving(
                            fragments,
                            &source[content.span.range()],
                            style,
                            link.clone(),
                        );
                    } else {
                        append_inline(source, &content.children, style, link.clone(), fragments);
                    }
                }
            }
            CommonMarkNodeKind::Image(_) => {
                // Inline images are not yet represented by InlineFragment.
                // Retain their complete source rather than collapsing to alt text.
                push_fragment(fragments, &source[child.span.range()], style, link.clone());
            }
            _ => {
                if child.children.is_empty() {
                    push_fragment(fragments, &source[child.span.range()], style, link.clone());
                } else {
                    append_inline(source, &child.children, style, link.clone(), fragments);
                }
            }
        }
    }
}

fn push_fragment(
    fragments: &mut Vec<InlineFragment>,
    text: &str,
    style: InlineStyle,
    link: Option<InlineLink>,
) {
    if text.is_empty() {
        return;
    }
    fragments.push(InlineFragment {
        text: text.to_owned(),
        style,
        html_style: None,
        link,
        footnote: None,
        math: None,
        preserve_source: false,
    });
}

fn push_source_preserving(
    fragments: &mut Vec<InlineFragment>,
    raw: &str,
    style: InlineStyle,
    link: Option<InlineLink>,
) {
    push_fragment(fragments, raw, style, link);
    if let Some(fragment) = fragments.last_mut() {
        fragment.preserve_source = true;
    }
}

fn decoded_span(source: &str, span: super::super::syntax::SourceSpan) -> String {
    super::decode_backslash_escapes_and_entities(&source[span.range()])
}

fn normalize_code_span(source: &str, children: &[CommonMarkNode]) -> String {
    let mut content = String::new();
    for child in children {
        if let CommonMarkNodeKind::VirtualSpaces(count) = child.kind {
            content.extend(std::iter::repeat_n(' ', count));
        } else {
            content.push_str(&source[child.span.range()]);
        }
    }
    content = content.replace("\r\n", " ").replace(['\r', '\n'], " ");
    if content.len() >= 2
        && content.starts_with(' ')
        && content.ends_with(' ')
        && content.chars().any(|ch| ch != ' ')
    {
        content.remove(0);
        content.pop();
    }
    content
}

fn fenced_code_text(source: &str, children: &[CommonMarkNode]) -> String {
    without_final_line_ending(content_text(source, children))
}

fn native_block_source(source: &str, node: &CommonMarkNode) -> String {
    without_final_line_ending(source[node.span.range()].to_owned())
}

fn trailing_blank_lines(source: &str, item: &CommonMarkNode) -> usize {
    without_final_line_ending(source[item.span.range()].to_owned())
        .split('\n')
        .rev()
        .take_while(|line| line.trim().is_empty())
        .count()
}

fn without_final_line_ending(mut text: String) -> String {
    let final_line_ending_len = if text.ends_with("\r\n") {
        2
    } else if matches!(text.as_bytes().last(), Some(b'\r' | b'\n')) {
        1
    } else {
        0
    };
    text.truncate(text.len() - final_line_ending_len);
    text
}

fn content_text(source: &str, children: &[CommonMarkNode]) -> String {
    let mut text = String::new();
    for child in children {
        if let CommonMarkNodeKind::VirtualSpaces(count) = child.kind {
            text.extend(std::iter::repeat_n(' ', count));
        } else {
            text.push_str(&source[child.span.start..child.span.end]);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{NativeBlockDocument, to_native_document};
    use crate::components::markdown::commonmark::CommonMarkParser;
    use crate::components::{BlockKind, InlineInsertionAttributes, InlineLink};
    use std::collections::BTreeSet;
    use uuid::Uuid;

    fn visit_native_record(
        document: &NativeBlockDocument,
        id: Uuid,
        parent: Option<Uuid>,
        visited: &mut BTreeSet<Uuid>,
    ) {
        assert!(visited.insert(id), "record {id} occurs more than once");
        let record = document
            .blocks
            .iter()
            .find(|record| record.id == id)
            .expect("tree reference must resolve");
        assert_eq!(record.parent, parent, "incorrect parent for {id}");
        if !record.kind.supports_children() {
            assert!(record.content.is_empty(), "leaf {id} owns children");
        }
        for child in &record.content {
            visit_native_record(document, *child, Some(id), visited);
        }
    }

    #[test]
    fn native_adapter_preserves_inline_styles_and_link_metadata() {
        let source = "**bold** *em* `code` &amp; [link](/url \"title\") <https://example.com>";
        let document = CommonMarkParser::parse(source);
        let blocks = to_native_document(source, &document).blocks;
        let title = &blocks[0].title;
        assert_eq!(
            title.visible_text(),
            "bold em code & link https://example.com"
        );
        assert!(
            title
                .fragments
                .iter()
                .any(|fragment| fragment.text == "bold" && fragment.style.bold)
        );
        assert!(
            title
                .fragments
                .iter()
                .any(|fragment| fragment.text == "em" && fragment.style.italic)
        );
        assert!(
            title
                .fragments
                .iter()
                .any(|fragment| fragment.text == "code" && fragment.style.code)
        );
        assert!(title.fragments.iter().any(|fragment| {
            matches!(
                &fragment.link,
                Some(InlineLink::Inline { destination, title })
                    if destination == "/url" && title.as_deref() == Some("title")
            )
        }));
        assert!(title.fragments.iter().any(|fragment| {
            matches!(
                &fragment.link,
                Some(InlineLink::Autolink { target }) if target == "https://example.com"
            )
        }));
    }

    #[test]
    fn native_adapter_preserves_autolink_literal_bytes() {
        let source = "<https://example.com?find=\\*>";
        let document = CommonMarkParser::parse(source);
        let native = to_native_document(source, &document);
        let title = &native.blocks[0].title;
        assert_eq!(title.visible_text(), "https://example.com?find=\\*");
        assert_eq!(title.serialize_markdown(), source);
    }

    #[test]
    fn native_adapter_retains_reference_labels_and_image_source() {
        let source = "[ref][label] ![alt](image.png)\n\n[label]: /reference\n";
        let document = CommonMarkParser::parse(source);
        let native = to_native_document(source, &document);
        assert_eq!(native.blocks.len(), 2);
        assert_eq!(native.blocks[1].kind, BlockKind::RawMarkdown);
        assert_eq!(
            native.blocks[1].raw_fallback.as_deref(),
            Some("[label]: /reference")
        );
        assert_eq!(native.link_references["label"].destination, "/reference");
        assert_eq!(native.image_references["label"].src, "/reference");
        let title = &native.blocks[0].title;
        assert!(title.fragments.iter().any(|fragment| {
            matches!(
                &fragment.link,
                Some(InlineLink::Reference { label, destination })
                    if label == "label" && destination == "/reference"
            )
        }));
        assert!(title.visible_text().contains("![alt](image.png)"));
    }

    #[test]
    fn native_adapter_preserves_raw_inline_html_source_during_edits() {
        let source = "before <a href=\"&ouml;\\*\">&ouml;</a> after";
        let canonical = "before <a href=\"&ouml;\\*\">ö</a> after";
        let document = CommonMarkParser::parse(source);
        let native = to_native_document(source, &document);
        let title = &native.blocks[0].title;
        assert_eq!(title.visible_text(), canonical);
        assert_eq!(title.serialize_markdown(), canonical);
        assert!(
            title
                .fragments
                .iter()
                .any(|fragment| fragment.preserve_source)
        );

        let edited =
            title.replace_visible_range(0..0, "prefix ", InlineInsertionAttributes::default());
        assert_eq!(
            edited.tree.serialize_markdown(),
            format!("prefix {canonical}")
        );
    }

    #[test]
    fn native_adapter_builds_a_connected_graph_for_every_commonmark_example() {
        #[derive(serde::Deserialize)]
        struct SpecExample {
            example: usize,
            markdown: String,
        }

        let examples: Vec<SpecExample> = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/commonmark-0.31.2/spec.json"
        ))
        .expect("CommonMark spec JSON should be valid");
        assert_eq!(examples.len(), 652);
        for example in examples {
            let document = CommonMarkParser::parse(&example.markdown);
            let native = to_native_document(&example.markdown, &document);
            let unique_ids = native
                .blocks
                .iter()
                .map(|record| record.id)
                .collect::<BTreeSet<_>>();
            assert_eq!(
                unique_ids.len(),
                native.blocks.len(),
                "duplicate record ID in example {}",
                example.example
            );
            let mut visited = BTreeSet::new();
            for root in &native.roots {
                visit_native_record(&native, *root, None, &mut visited);
            }
            assert_eq!(
                visited.len(),
                native.blocks.len(),
                "orphan record in example {}",
                example.example
            );
        }
    }

    #[test]
    fn native_adapter_reference_registry_is_case_folded_and_first_definition_wins() {
        let source = "[ẞ]: /first\n[ss]: /second\n\n[link][SS] ![cover][ss]\n";
        let document = CommonMarkParser::parse(source);
        let native = to_native_document(source, &document);
        assert_eq!(native.link_references.len(), 1);
        assert_eq!(native.link_references["ss"].destination, "/first");
        assert_eq!(native.image_references["ss"].src, "/first");
        let definitions = native
            .blocks
            .iter()
            .filter(|record| record.kind == BlockKind::RawMarkdown)
            .collect::<Vec<_>>();
        assert_eq!(definitions.len(), 2);
        assert_eq!(definitions[0].raw_fallback.as_deref(), Some("[ẞ]: /first"));
        assert_eq!(
            definitions[1].raw_fallback.as_deref(),
            Some("[ss]: /second")
        );
        assert!(native.blocks[2].title.fragments.iter().any(|fragment| {
            matches!(
                &fragment.link,
                Some(InlineLink::Reference { label, destination })
                    if label == "SS" && destination == "/first"
            )
        }));
    }

    #[test]
    fn native_adapter_builds_heading_paragraph_and_code_records() {
        let source = "# Head\n\npara\nsoft\n\n```rust\nfn main() {}\n```\n";
        let document = CommonMarkParser::parse(source);
        let blocks = to_native_document(source, &document).blocks;
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].kind, BlockKind::Heading { level: 1 });
        assert_eq!(blocks[0].title.visible_text(), "Head");
        assert_eq!(blocks[1].kind, BlockKind::Paragraph);
        assert_eq!(blocks[1].title.visible_text(), "para\nsoft");
        assert_eq!(
            blocks[2].kind,
            BlockKind::CodeBlock {
                language: Some("rust".into())
            }
        );
        assert_eq!(blocks[2].title.visible_text(), "fn main() {}");
    }

    #[test]
    fn native_adapter_builds_quote_and_nested_list_hierarchy() {
        let source = "> outer\n> - one\n>   - nested\n> - two\n";
        let document = CommonMarkParser::parse(source);
        let native = to_native_document(source, &document);
        let quote = native
            .blocks
            .iter()
            .find(|record| record.kind == BlockKind::Quote)
            .expect("quote record");
        assert_eq!(native.roots, vec![quote.id]);
        assert_eq!(quote.parent, None);
        assert_eq!(quote.title.visible_text(), "outer");
        assert_eq!(quote.content.len(), 2);
        let record = |id| {
            native
                .blocks
                .iter()
                .find(|record| record.id == id)
                .expect("child record")
        };
        let one = record(quote.content[0]);
        assert_eq!(one.kind, BlockKind::BulletedListItem);
        assert_eq!(one.title.visible_text(), "one");
        assert_eq!(one.parent, Some(quote.id));
        assert_eq!(one.content.len(), 1);
        let nested = record(one.content[0]);
        assert_eq!(nested.title.visible_text(), "nested");
        assert_eq!(nested.parent, Some(one.id));
        let two = record(quote.content[1]);
        assert_eq!(two.title.visible_text(), "two");
        assert!(two.content.is_empty());
    }

    #[test]
    fn native_adapter_raw_fallback_preserves_literal_and_link_boundaries() {
        for source in [
            "\\## foo\n",
            "foo&#10;&#10;bar\n",
            "[](./target.md)\n",
            "[![moon](moon.jpg)](/uri)\n",
            "[link](</my uri>)\n",
            "Foo *bar\nbaz*\n====\n",
            "> foo\n    - bar\n",
            "- a\n - b\n  - c\n   - d\n    - e\n",
            "- # Foo\n- Bar\n  ---\n  baz\n",
        ] {
            let document = CommonMarkParser::parse(source);
            let native = to_native_document(source, &document);
            assert_eq!(native.blocks.len(), 1, "source: {source:?}");
            assert_eq!(native.blocks[0].kind, BlockKind::RawMarkdown);
            assert_eq!(
                native.blocks[0].raw_fallback.as_deref(),
                Some(source.strip_suffix('\n').unwrap_or(source))
            );
        }
    }

    #[test]
    fn native_adapter_preserves_adjacent_list_marker_boundaries() {
        let source = "- foo\n- bar\n+ baz\n";
        let document = CommonMarkParser::parse(source);
        let native = to_native_document(source, &document);
        assert_eq!(native.roots.len(), 3);
        assert_eq!(native.blocks[2].kind, BlockKind::RawMarkdown);
        assert_eq!(native.blocks[2].raw_fallback.as_deref(), Some("+ baz"));
    }

    #[test]
    fn native_adapter_raw_fallback_preserves_unsupported_inline_nesting() {
        for source in [
            "*foo **bar** baz*\n",
            "*foo [bar](/url)*\n",
            "**foo **bar****\n",
        ] {
            let document = CommonMarkParser::parse(source);
            let native = to_native_document(source, &document);
            assert_eq!(native.blocks.len(), 1, "source: {source:?}");
            assert_eq!(native.blocks[0].kind, BlockKind::RawMarkdown);
            assert_eq!(
                native.blocks[0].raw_fallback.as_deref(),
                Some(source.strip_suffix('\n').unwrap_or(source))
            );
        }

        let source = "[**go** now](https://example.com)\n";
        let document = CommonMarkParser::parse(source);
        let native = to_native_document(source, &document);
        assert_eq!(native.blocks[0].kind, BlockKind::Paragraph);
    }

    #[test]
    fn native_adapter_does_not_add_an_indented_code_terminal_blank_line() {
        let source = "    alpha\n\n    beta\n";
        let document = CommonMarkParser::parse(source);
        let native = to_native_document(source, &document);
        assert_eq!(native.blocks.len(), 1);
        assert_eq!(native.blocks[0].title.visible_text(), "alpha\n\nbeta");
    }

    #[test]
    fn native_adapter_distinguishes_empty_and_single_blank_fenced_code() {
        let empty = "```\n```\n";
        let document = CommonMarkParser::parse(empty);
        let native = to_native_document(empty, &document);
        assert_eq!(
            native.blocks[0].kind,
            BlockKind::CodeBlock { language: None }
        );
        assert_eq!(native.blocks[0].title.visible_text(), "");

        for source in ["```\n\n```\n", "> ```\n> \n> ```\n"] {
            let document = CommonMarkParser::parse(source);
            let native = to_native_document(source, &document);
            assert_eq!(native.blocks.len(), 1, "source: {source:?}");
            assert_eq!(native.blocks[0].kind, BlockKind::RawMarkdown);
            assert_eq!(
                native.blocks[0].raw_fallback.as_deref(),
                Some(source.strip_suffix('\n').unwrap_or(source))
            );
        }
    }

    #[test]
    fn native_adapter_restores_blank_lines_before_non_paragraph_list_children() {
        let source = "- foo\n\n      bar\n";
        let document = CommonMarkParser::parse(source);
        let native = to_native_document(source, &document);
        let item = &native.blocks[0];
        assert_eq!(item.kind, BlockKind::BulletedListItem);
        assert_eq!(item.content.len(), 2);
        let separator = native
            .blocks
            .iter()
            .find(|record| record.id == item.content[0])
            .expect("list separator record");
        assert_eq!(separator.kind, BlockKind::Paragraph);
        assert_eq!(separator.title.visible_text(), "");
        let code = native
            .blocks
            .iter()
            .find(|record| record.id == item.content[1])
            .expect("list code record");
        assert_eq!(code.kind, BlockKind::CodeBlock { language: None });
    }

    #[test]
    fn native_adapter_raw_fallback_preserves_ordered_list_start_and_children() {
        for source in [
            "0. zero\n1. one\n",
            "3. three\n4. four\n",
            "> 3. three\n> 4. four\n",
            "1.  foo\n\n    - bar\n",
            "1.  A paragraph\n    with two lines.\n\n        indented code\n\n    > A block quote.\n",
        ] {
            let document = CommonMarkParser::parse(source);
            let native = to_native_document(source, &document);
            assert_eq!(native.roots.len(), 1, "source: {source:?}");
            assert_eq!(native.blocks.len(), 1, "source: {source:?}");
            assert_eq!(native.blocks[0].kind, BlockKind::RawMarkdown);
            assert_eq!(
                native.blocks[0].raw_fallback.as_deref(),
                Some(source.strip_suffix('\n').unwrap_or(source))
            );
        }
    }

    #[test]
    fn native_adapter_preserves_html_or_uses_raw_fallback() {
        let document = CommonMarkParser::parse("<div>\nsafe\n</div>\n");
        let native = to_native_document("<div>\nsafe\n</div>\n", &document);
        assert_eq!(native.blocks[0].kind, BlockKind::HtmlBlock);
        assert_eq!(
            native.blocks[0].raw_fallback.as_deref(),
            Some("<div>\nsafe\n</div>")
        );

        let source = "<script>alert('x')</script>\n";
        let document = CommonMarkParser::parse(source);
        let native = to_native_document(source, &document);
        assert_eq!(native.blocks[0].kind, BlockKind::RawMarkdown);
        assert_eq!(
            native.blocks[0].raw_fallback.as_deref(),
            Some("<script>alert('x')</script>")
        );
    }
}
